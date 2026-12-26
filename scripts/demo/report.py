"""What was checked, what was seen, and what came of it.

A check passes only when everything it demanded held, and it must have demanded something: one that looked at nothing has failed.
"""

import json
import re
import time
import traceback
from pathlib import Path

from session import Failure

WORD = {"passed": "passed", "failed": "FAILED", "skipped": "skipped"}


class Skip(Exception):
    """The feature is not in this build yet. The text says what is missing."""


class Check:
    def __init__(self, report, part, name):
        self.report, self.part, self.name = report, part, name
        self.status, self.reason = None, ""
        self.demands, self.pictures, self.facts, self.wrong = [], [], [], []
        self.term = None  # whose picture is taken when something goes wrong
        self.look = False  # a person should look as well
        self.began = time.time()

    def need(self, ok, what, found=None):
        """Something that has to be true. Goes on when it is not, so that the report has all of it."""
        self.demands.append((bool(ok), what if found is None else f"{what} (found: {found})"))
        if not ok:
            self.wrong.append(self.demands[-1][1])
        return bool(ok)

    def must(self, ok, what, found=None):
        """The same, but without it there is no use in going on."""
        if not self.need(ok, what, found):
            raise Failure("")

    def shows(self, term, pattern, what=None, timeout=10):
        """The screen says this, now or soon."""
        try:
            at = term.wait(pattern, timeout)
        except Failure:
            self.need(False, what or f"the screen shows {pattern!r}", f"it did not within {timeout} s")
            raise Failure("") from None
        self.need(True, what or f"the screen shows {pattern!r}")
        return at

    def fact(self, what, value):
        self.facts.append((what, value))

    def see(self, term, name=None):
        """Keeps a picture of the terminal."""
        return self.keep(term.picture(), name)

    def keep(self, image, name=None):
        slug = re.sub(r"[^a-z0-9]+", "-", f"{self.part} {self.name} {name or ''}".lower()).strip("-")
        path = self.report.out / "pictures" / f"{slug}.png"
        n = 1
        while path.exists():
            n += 1
            path = path.with_name(f"{slug}-{n}.png")
        image.save(path)
        self.pictures.append(f"pictures/{path.name}")
        return image

    def __enter__(self):
        return self

    def __exit__(self, kind, error, trace):
        if kind and not issubclass(kind, Exception):
            return False
        if kind is Skip:
            self.status, self.reason = "skipped", str(error)
        else:
            if error and str(error):
                text = str(error) if kind is Failure else "".join(traceback.format_exception_only(kind, error)).strip()
                self.wrong.append(text.split("\n")[0][:400])
                if kind is not Failure:
                    # Then the script is at fault, and it should say where.
                    self.wrong.append("the check itself broke: " + traceback.format_tb(trace)[-1].strip().split("\n")[0])
            if not self.demands and not self.wrong:
                self.wrong.append("this check looked at nothing")
            self.status = "failed" if self.wrong else "passed"
            self.reason = "; ".join(self.wrong)
            if self.wrong and self.term:
                try:
                    self.see(self.term, "failed")
                except Exception as e:
                    self.reason += f"; and no picture: {e}"
        self.report.done(self)
        return True


class Report:
    def __init__(self, out, about):
        self.out, self.about, self.checks, self.tables = Path(out), about, [], []
        self.began = time.time()

    def check(self, part, name):
        return Check(self, part, name)

    def skip(self, part, name, why):
        with self.check(part, name):
            raise Skip(why)

    def done(self, check):
        check.seconds = round(time.time() - check.began, 1)
        self.checks.append(check)
        print(f"{WORD[check.status]:8} {check.part:9} {check.name}" + (f"\n         {check.reason}" if check.reason else ""), flush=True)
        # After each one, so that a run that is cut off leaves what it knows.
        self.write()

    def table(self, title, head, rows, note=""):
        self.tables.append((title, head, rows, note))

    def count(self, status):
        return sum(c.status == status for c in self.checks)

    def write(self, finished=False):
        checks = [{"part": c.part, "name": c.name, "status": c.status, "reason": c.reason, "seconds": c.seconds,
                   "looked_at": [{"ok": ok, "what": what} for ok, what in c.demands], "facts": dict(c.facts),
                   "pictures": c.pictures} for c in self.checks]
        tables = [{"title": t, "head": h, "rows": r, "note": n} for t, h, r, n in self.tables]
        counts = {s: self.count(s) for s in WORD}
        data = {"about": self.about, "finished": finished, "minutes": round((time.time() - self.began) / 60, 1), "counts": counts,
                "checks": checks, "tables": tables}
        (self.out / "report.json").write_text(json.dumps(data, indent=1, ensure_ascii=False, default=str))
        (self.out / "report.md").write_text(self.markdown(counts, finished))

    def markdown(self, counts, finished):
        cell = lambda v: str(v).replace("|", "\\|").replace("\n", " ")
        out = ["# Demo of Rewind", ""]
        if not finished:
            out += ["**This run was cut off, so something is missing here.**", ""]
        out += [f"{counts['passed']} passed, {counts['failed']} failed, {counts['skipped']} skipped.", "",
                "The real program ran in a pseudo terminal that understands pictures (the kitty graphics protocol), and what it sent was "
                "drawn as a terminal would draw it. No window was opened. It was in a closed room: an empty home folder, no network, "
                "scripted or fake models. Passed means that everything listed under a check was true when it was looked at. It does not mean "
                "that somebody found it beautiful; the pictures are there for that. Skipped means that the program cannot do it yet or that "
                "this script could not judge it, for the reason given.", ""]
        out += [f"- {k}: {cell(v)}" for k, v in self.about.items()]
        for title, status in (("Failed", "failed"), ("Skipped", "skipped")):
            some = [c for c in self.checks if c.status == status]
            if some:
                out += ["", f"## {title}", ""]
                for c in some:
                    see = "".join(f" [picture]({p})" for p in c.pictures[-1:])
                    out.append(f"- **{c.part}: {c.name}.** {cell(c.reason)}{see}")
        for title, head, rows, note in self.tables:
            out += ["", f"## {title}", ""] + ([note, ""] if note else [])
            out += ["| " + " | ".join(head) + " |", "|" + "---|" * len(head)]
            out += ["| " + " | ".join(cell(v) for v in r) + " |" for r in rows]
        out += ["", "## Everything that was looked at", ""]
        last = None
        for c in self.checks:
            if c.part != last:
                out += ["", f"### {c.part.capitalize()}", ""]
                last = c.part
            out.append(f"- {c.name}: **{c.status}**")
            out += [f"  - {'yes' if ok else 'NO'}: {cell(what)}" for ok, what in c.demands]
            out += [f"  - {k}: {cell(v)}" for k, v in c.facts]
            if c.pictures:
                out.append("  - " + ", ".join(f"[{Path(p).stem}]({p})" for p in c.pictures))
        return "\n".join(out) + "\n"
