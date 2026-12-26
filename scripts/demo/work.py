"""One real task from beginning to end: run it, race it, copy the winner, take it back. Every file is compared by its hash."""

import subprocess

from project import changed, hashes
from term import *

TEST = "python3 -m unittest"


def tests_pass(shop):
    env = {"PATH": "/usr/bin:/bin", "PYTHONDONTWRITEBYTECODE": "1"}
    r = subprocess.run(["sh", "-c", TEST], cwd=shop, capture_output=True, text=True, env=env)
    return r.returncode == 0, (r.stderr.strip().split("\n") or [""])[-1]


def short(state, path):
    what, mode = state.get(path, ("not there", ""))
    return f"{what[:12]} {mode}".strip()


def run(report, shop):
    begin = hashes(shop, git=True)
    steps = [("at the start", begin)]
    same = lambda c, what, against=begin: c.need(not changed(against, now := hashes(shop, git=True)), what, changed(against, now) or f"{len(now)} files and folders, all the same")
    with Term(["--model", "demo"], shop) as s:
        with report.check("work", "a task on real files") as c:
            c.term = s
            c.need(not tests_pass(shop)[0], "the tests of the project fail before", tests_pass(shop)[1])
            c.shows(s, HOME_WORDS)
            s.run(1.5)
            c.see(s, "home")
            waited = s.send("Fix the failing tests")
            c.fact("until the session had opened and took the prompt", f"{waited:.1f} s after it was typed" if waited > 0.4 else "at once")
            c.shows(s, r"esc to stop", timeout=10)
            c.shows(s, r"Running python3 -m unittest", "it runs the tests, and says so", 30)
            c.see(s, "running")
            c.shows(s, r"Don't\s+apply\s+this\s+attempt", "it comes to an end, honest that this attempt is not good", 90)
            s.run(0.8)
            c.see(s, "done")
            text = s.term.text()
            c.need("cart.py" in text or "sample_receipt" in text, "the conversation names the file it changed")
            same(c, "the real folder is untouched, although the agent changed files")
            steps.append(("after the task", hashes(shop, git=True)))
        with report.check("work", "going back in time") as c:
            c.term = s
            s.keys("left", pause=0.7)
            c.see(s, "the tape")
            s.keys("left", "left", pause=0.4)
            s.keys("home", pause=0.6)
            c.need(not s.find("apply this attempt"), "the conversation goes back with it", "the last answer is gone" if not s.find("apply this attempt") else "it still shows")
            s.keys("enter", pause=0.6)
            c.see(s, "at the start")
        with report.check("work", "a race of three") as c:
            c.term = s
            s.type(f"/race 3 {TEST}", enter=True)
            c.shows(s, r"What should 3 lanes try|Race of 3 lanes", "it waits for the prompt of the race")
            c.see(s, "armed")
            s.type("Fix the failing tests", enter=True)
            c.shows(s, r"Lane 3", timeout=20)
            s.run(3)
            c.see(s, "three lanes")
            s.keys("ctrl+g", pause=0.8)
            c.see(s, "in columns")
            s.keys("ctrl+g", pause=0.3)
            c.shows(s, r"Lane \d (won|wins)", "one lane wins", 120)
            s.run(1)
            c.see(s, "won")
            text = s.term.text()
            won = re.search(r"Lane (\d) (won|wins)", text)
            c.need(won and won[1] != "1", "not lane 1, whose attempt is wrong by design", won and won[0])
            c.need(re.search(r"Checked with python3 -m unittest\s+passed", text), "the winner passed the check, and it says so")
            same(c, "the real folder is still untouched")
            steps.append(("after the race", hashes(shop, git=True)))
        with report.check("work", "apply the winner") as c:
            c.term = s
            s.type("/apply", enter=True)
            c.shows(s, r"files? would change", "it says first how many files would change")
            s.run(0.8)
            c.see(s, "review")
            same(c, "nothing is copied before the answer")
            s.answer()
            c.shows(s, r"Applied \d+ files? to", "it says that it applied them")
            s.run(0.5)
            c.see(s, "copied")
            after = hashes(shop, git=True)
            steps.append(("after /apply", after))
            c.need(changed(begin, after) == ["cart.py", "sample_receipt.txt"], "exactly the two files of the winner changed", changed(begin, after))
            c.need(all(begin[k][1] == after[k][1] for k in begin if k in after), "no file has other rights than before")
            c.need(tests_pass(shop)[0], "the tests pass in the real folder now, run by this script", tests_pass(shop)[1])
        with report.check("work", "take it back") as c:
            c.term = s
            s.type("/unapply", enter=True)
            c.shows(s, r"put the old files back", "it asks first")
            s.run(0.6)
            c.see(s, "question")
            s.answer()
            c.shows(s, r"as it was before", "it says that the folder is as it was")
            s.run(0.4)
            c.see(s, "taken back")
            same(c, "every file is byte for byte what it was at the start, git's own included")
            c.need(not tests_pass(shop)[0], "and the tests fail again, as they did", tests_pass(shop)[1])
            steps.append(("after /unapply", hashes(shop, git=True)))
        with report.check("work", "/undo") as c:
            c.term = s
            s.type("/undo", enter=True)
            c.shows(s, r"Undone")
            s.run(0.5)
            c.see(s)
            c.need(s.find("Fix the failing tests"), "the last prompt is back in the composer, to change it")
            same(c, "the real folder did not change")
            s.keys("ctrl+u")
            c.need(s.leave() == 0, "it leaves with code 0")
            c.need(not s.left_behind(), "it leaves the terminal as it was", s.left_behind() or "nothing left behind")
    paths = [p for p in sorted(begin.keys() | {k for _, st in steps for k in st}) if not p.startswith(".git/") and begin.get(p, ("",))[0] != "folder"]
    report.table("Every file of the project, by hash", ["File"] + [n for n, _ in steps], [[p] + [short(st, p) for _, st in steps] for p in paths],
                 "The first twelve digits of SHA-256, and the rights. The files of git were compared as well, but are not listed.")
