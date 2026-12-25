#!/usr/bin/env python3
"""Proves every task is fair: its check fails on the start, passes on the solution, and fails on each wrong fix. The example
that agents get to see fails on the start and passes on the solution."""

import argparse
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
from tasklib import LIMIT, grade, load_tasks, missing, warm_up, work_copy


def variants(task):
    yield "start", None, False
    yield "solution", task.dir / "solution", True
    for wrong in sorted((task.dir / "wrong").iterdir()):
        yield f"wrong/{wrong.name}", wrong, False


def problems(task, show):
    if gone := missing(task):
        return [], f"skipped, not installed: {', '.join(gone)}"
    bad, times, shown = [], [], ""
    names = [name for name, _, _ in variants(task)]
    if len(names) < 3:
        bad.append("has no wrong fix")
    if (task.dir / "start").exists() and any((task.dir / "start" / f.name).exists() for f in (task.dir / "check").iterdir()):
        bad.append("a check file is also in the start")
    for name, overlay, want in variants(task):
        with work_copy(task, overlay) as folder:
            result = grade(task, folder)
            if name in ("start", "solution") and grade(task, folder, example=True).passed != want:
                bad.append(f"{name}: the example {'failed' if want else 'passed'}, which is wrong")
        times.append(result.seconds)
        if result.error:
            bad.append(f"{name}: the check could not run: {result.output[-400:]}")
        elif result.passed != want:
            bad.append(f"{name}: {'passed' if result.passed else 'failed'}, which is wrong\n{result.output[-1500:]}")
        if show and not result.passed:
            tail = [line for line in result.output.splitlines() if line.strip()]
            shown += f"\n    {name}: " + "\n      ".join(t[:200] for t in tail[-4:])
        if result.seconds > LIMIT:
            bad.append(f"{name}: the check took {result.seconds:.1f} s")
    return bad, f"{len(names)} variants, slowest check {max(times):.1f} s{shown}"


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("tasks", nargs="*", help="names or patterns, all by default")
    p.add_argument("--jobs", type=int, default=2)
    p.add_argument("--repeat", type=int, default=1, help="run everything this often, to catch flaky checks")
    p.add_argument("--show", action="store_true", help="print why each start and wrong fix failed")
    a = p.parse_args()
    tasks = load_tasks(a.tasks) * a.repeat
    warm_up(tasks)
    failed = skipped = 0
    with ThreadPoolExecutor(a.jobs) as pool:
        for task, (bad, note) in zip(tasks, pool.map(problems, tasks, [a.show] * len(tasks))):
            failed += bool(bad)
            skipped += note.startswith("skipped")
            print(f"{'FAIL' if bad else 'skip' if note.startswith('skipped') else 'ok  '} {task.name}: {note}", flush=True)
            for b in bad:
                print("    " + b.replace("\n", "\n    "))
    print(f"\n{len(tasks) - failed - skipped} ok, {failed} failed, {skipped} skipped")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
