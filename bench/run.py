#!/usr/bin/env python3
"""Runs a coding agent over the tasks in temporary copies and grades the results with hidden checks.

  run.py --rewind target/release/rewind --model anthropic/<model>
  run.py --rewind target/release/rewind --model anthropic/<model> --race 3
  run.py --agent 'some-agent --yes "$(cat "$BENCH_PROMPT_FILE")"'
  run.py selftest --rewind target/release/rewind

An --agent command runs with bash in the project folder and changes the files there. This costs real money.
"""

import argparse
import contextlib
import json
import os
import shlex
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tasklib import grade, load_tasks, missing, run_group, warm_up, work_copy

GIT = ["git", "-c", "user.name=bench", "-c", "user.email=bench@localhost", "-c", "commit.gpgsign=false", "-c", "core.hooksPath=/dev/null"]


def prompt(task):
    return f"{task.prompt.strip()}\n\nThis command shows the main problem. It must succeed, but it does not test everything above:\n\n{shlex.join(task.example)}\n"


# ---------------------------------------------------------------------------------- what an agent says it used

def usage(out):
    """Tokens and cost from the agent's output: Rewind's events, or the last JSON object that reports any."""
    found = {}
    for line in [*out.splitlines(), out]:
        try:
            e = json.loads(line)
        except ValueError:
            continue
        if not isinstance(e, dict):
            continue
        if e.get("event") == "step_added":
            for k, v in e["step"]["usage"].items():
                found[k] = found.get(k, 0) + v
        elif isinstance(u := e.get("usage"), dict) or "total_cost_usd" in e:
            u = u or {}
            # Here the cached part comes on top; Rewind and we count it as part of the input.
            cached = u.get("cache_read_input_tokens") or 0
            fresh = (u.get("input_tokens") or 0) + (u.get("cache_creation_input_tokens") or 0)
            found = {"input": fresh + cached, "output": u.get("output_tokens") or 0, "cached": cached} if u else {}
            if e.get("total_cost_usd") is not None:
                found["cost"] = e["total_cost_usd"]
    return found


def priced(used, price):
    if price and "input" in used and "cost" not in used:
        fresh, output, cached = price
        used = {**used, "cost": ((used["input"] - used["cached"]) * fresh + used["cached"] * cached + used["output"] * output) / 1e6}
    return used


# ---------------------------------------------------------------------------------------------------- one attempt

@contextlib.contextmanager
def project_for(task):
    with work_copy(task) as folder:
        env = {**os.environ, "GIT_CONFIG_GLOBAL": "/dev/null", "GIT_CONFIG_SYSTEM": "/dev/null"}
        for args in (["init", "-q", "-b", "main"], ["add", "-A"], ["commit", "-qm", "start"]):
            subprocess.run([*GIT, *args], cwd=folder, check=True, env=env)
        yield folder


def attempt(task, opts, command, extra=None, log=None):
    """Runs one command in a fresh copy. The result says how the hidden check went."""
    with project_for(task) as folder:
        side = folder.parent / "side"
        side.mkdir()
        (side / "prompt.md").write_text(prompt(task))
        env = {**os.environ, "BENCH_PROMPT_FILE": str(side / "prompt.md"), "BENCH_DIR": str(folder), **(extra or {})}
        if opts.rewind:
            env["XDG_DATA_HOME"] = str(side / "data")
        began = time.monotonic()
        code, out, err = run_group(command(folder), cwd=folder, env=env, timeout=opts.timeout)
        seconds = time.monotonic() - began
        if log:
            log.parent.mkdir(parents=True, exist_ok=True)
            log.write_text(f"{out}\n--- stderr, exit code {code}\n{err}")
        hidden = grade(task, folder)
        shown = grade(task, folder, example=True)
    if hidden.error:
        raise RuntimeError(f"the check of {task.name} could not run: {hidden.output[-300:]}")
    return {"pass": hidden.passed, "example": shown.passed, "seconds": round(seconds, 1), "exit": code, "usage": priced(usage(out), opts.price),
            "why": "" if hidden.passed else (hidden.output or "").strip()[-600:], "agent_error": err.strip()[-600:] if code != 0 else ""}


def rewind_command(task, opts):
    def command(folder):
        c = [opts.rewind, "run", "--json", "--apply", "--project", str(folder)]
        c += ["--model", opts.model] if opts.model else []
        c += ["--race", str(opts.race), "--check", shlex.join(task.example)] if opts.race > 1 else []
        return [*c, "--", prompt(task)]
    return command


def solve(task, opts, turn, logs):
    """One task, one time: a single attempt, Rewind's own race, or for other agents a race that we hold."""
    if opts.rewind:
        result = attempt(task, opts, rewind_command(task, opts), opts.extra(task) if opts.extra else None, logs / f"{task.name}-{turn}.log")
        return {**result, "attempts": opts.race}
    command = lambda folder: ["bash", "-c", opts.agent]
    done = []

    def lane(n):
        done.append(attempt(task, opts, command, {**(opts.extra(task) if opts.extra else {}), "BENCH_LANE": str(n)}, logs / f"{task.name}-{turn}-{n}.log"))

    began = time.monotonic()
    with ThreadPoolExecutor(opts.race) as pool:
        list(pool.map(lane, range(opts.race)))
    # Chosen only by what a user could see too: the first to finish that passes the example.
    winner = min(done, key=lambda r: (not r["example"], r["seconds"]))
    total = {}
    for r in done:
        for k, v in r["usage"].items():
            total[k] = total.get(k, 0) + v
    return {**winner, "seconds": max(r["seconds"] for r in done), "usage": total, "attempts": opts.race,
            "lanes_passed": sum(r["pass"] for r in done), "wall": round(time.monotonic() - began, 1)}


# --------------------------------------------------------------------------------------------------------- report

def number(n):
    return f"{n / 1e6:.2f}M" if n >= 1e6 else f"{n / 1e3:.1f}k" if n >= 1e3 else str(n)


def report(meta, rows):
    lines = [f"**{meta['agent']}**, {'race of ' + str(meta['race']) if meta['race'] > 1 else 'single attempts'}, {meta['at'][:10]}", "",
             "| task | passed | median time | tokens in / out | cost |", "|---|---|---|---|---|"]

    def line(name, group):
        times = sorted(r["seconds"] for r in group)
        used = [r["usage"] for r in group]
        # A total over only some of the runs would look too cheap.
        tokens = f"{number(sum(u['input'] for u in used))} / {number(sum(u['output'] for u in used))}" if all("input" in u for u in used) else "not reported"
        cost = f"${sum(u['cost'] for u in used):.2f}" if all("cost" in u for u in used) else "not reported"
        return f"| {name} | {sum(r['pass'] for r in group)} of {len(group)} | {times[len(times) // 2]:.0f} s | {tokens} | {cost} |"

    names = list(dict.fromkeys(r["task"] for r in rows))
    lines += [line(n, [r for r in rows if r["task"] == n]) for n in names]
    if rows:
        lines.append(line("**all**", rows))
    fooled = sum(r["example"] and not r["pass"] for r in rows)
    lines += ["", f"{fooled} of {len(rows)} results passed the example the agent could see and still failed the hidden check."]
    if stopped := sum(r["exit"] is None for r in rows):
        lines.append(f"{stopped} ran into the time limit of {meta['timeout']:.0f} s.")
    if meta["skipped"]:
        lines.append(f"Skipped, because a tool is not installed: {', '.join(meta['skipped'])}.")
    if meta["errors"]:
        lines.append(f"Not counted, because the harness failed: {', '.join(meta['errors'])}.")
    return "\n".join(lines) + "\n"


def run(opts):
    tasks = load_tasks(opts.tasks)
    skipped = [t.name for t in tasks if missing(t)]
    tasks = [t for t in tasks if t.name not in skipped]
    warm_up(tasks)
    name = opts.name or (f"Rewind, {opts.model or 'default model'}" if opts.rewind else opts.agent)
    meta = {"agent": name, "race": opts.race, "repeat": opts.repeat, "timeout": opts.timeout, "at": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
            "skipped": skipped, "errors": []}
    logs = opts.out.with_name(opts.out.stem + "-logs")
    rows, lock = [], threading.Lock()

    def save():
        opts.out.parent.mkdir(parents=True, exist_ok=True)
        rows.sort(key=lambda r: (r["task"], r["turn"]))
        opts.out.write_text(json.dumps({**meta, "results": rows}, indent=1, ensure_ascii=False) + "\n")
        opts.out.with_suffix(".md").write_text(report(meta, rows))

    def job(work):
        task, turn = work
        try:
            result = solve(task, opts, turn, logs)
        except (RuntimeError, OSError, subprocess.SubprocessError) as e:
            with lock:
                meta["errors"].append(f"{task.name} ({e})")
            print(f"ERROR {task.name}: {e}", file=sys.stderr)
            return
        with lock:
            rows.append({"task": task.name, "turn": turn, **result})
            save()  # after each, because a long run may be interrupted
        print(f"{'pass' if result['pass'] else 'FAIL'} {task.name} {result['seconds']} s", file=sys.stderr, flush=True)

    with ThreadPoolExecutor(opts.jobs) as pool:
        list(pool.map(job, [(t, n) for n in range(opts.repeat) for t in tasks]))
    save()
    return meta, rows


# ------------------------------------------------------------------------------------------------------- selftest

def selftest(opts):
    """Known agents must get known results. No model is asked: the answers are the reference solutions."""
    sys.path.insert(0, str(Path(__file__).resolve().parent / "undo"))
    from fake_model import LaneModel
    from undo import clean_env

    failed = []

    def expect(name, good):
        print(f"{'ok  ' if good else 'FAIL'} {name}")
        failed.extend([] if good else [name])

    tasks = [t for t in load_tasks(opts.tasks) if not missing(t)]
    wrong = lambda t: next(p for p in sorted((t.dir / "wrong").iterdir()))
    paths = lambda t: {"BENCH_SOLUTION": str(t.dir / "solution"), "BENCH_WRONG": str(wrong(t))}
    with tempfile.TemporaryDirectory(prefix="run-") as temp:
        base = {**vars(opts), "rewind": None, "extra": paths, "race": 1, "repeat": 1, "price": None, "timeout": 120, "name": None, "model": None}

        def go(label, **changes):
            return run(argparse.Namespace(**{**base, "out": Path(temp, f"{label}.json"), **changes}))

        report_usage = """echo '{"type":"result","total_cost_usd":0.25,"usage":{"input_tokens":10,"cache_read_input_tokens":90,"output_tokens":5}}'"""
        _, rows = go("solution", agent=f'cp -r "$BENCH_SOLUTION"/. . && {report_usage}')
        expect(f"copying the solution passes {len(tasks)} of {len(tasks)}", len(rows) == len(tasks) and all(r["pass"] and r["example"] for r in rows))
        expect("reported tokens and cost are read", all(r["usage"] == {"input": 100, "output": 5, "cached": 90, "cost": 0.25} for r in rows))
        _, rows = go("wrong", agent='cp -r "$BENCH_WRONG"/. .')
        expect("wrong fixes pass none", len(rows) == len(tasks) and not any(r["pass"] for r in rows))
        print(f"     {sum(r['example'] for r in rows)} of them pass the example, so the hidden checks matter")
        few = [t.name for t in tasks[:3]]
        _, rows = go("race", tasks=few, race=3, agent='[ $BENCH_LANE != 2 ] || cp -r "$BENCH_SOLUTION"/. .')
        expect("a race finds the one good lane", all(r["pass"] and r["lanes_passed"] == 1 for r in rows))
        _, rows = go("slow", tasks=few[:1], timeout=1, agent="sleep 60")
        expect("a time out is a failure, not a hang", rows[0]["exit"] is None and not rows[0]["pass"] and rows[0]["seconds"] < 10)

        if opts.rewind:
            fixes = {t.name: {str(p.relative_to(t.dir / "solution")): p.read_text() for p in (t.dir / "solution").rglob("*") if p.is_file()} for t in tasks}
            by_prompt = {t.prompt.strip()[:200]: t.name for t in tasks}

            def script(text, lane):
                name = next(n for start, n in by_prompt.items() if text.startswith(start))
                # In a race the first lane gives up at once, and only the second does the work.
                return [] if lane % 2 else [("write", {"path": p, "content": c}) for p, c in fixes[name].items()]

            # Rewind hides the home folder. Tools that are links into an unusual place there have to be named.
            tools = {os.path.realpath(shutil.which(n)) for t in tasks for n in t.needs}
            expose = sorted({str(Path(x).parent.parent) for x in tools if x.startswith(os.path.expanduser("~/"))})
            Path(temp, "config/rewind").mkdir(parents=True)
            Path(temp, "config/rewind/config.toml").write_text(f"expose = {json.dumps(expose)}\n")
            env = clean_env(XDG_CONFIG_HOME=str(Path(temp, "config")))
            os.environ.clear()
            os.environ.update(env)
            for race in (1, 2):
                with LaneModel(script) as model:
                    os.environ["OPENAI_BASE_URL"] = model.url
                    _, rows = go(f"rewind-{race}", rewind=opts.rewind, model="local/scripted", race=race, extra=None)
                expect(f"Rewind applies the solution, {'race of 2' if race > 1 else 'single'}: {sum(r['pass'] for r in rows)} of {len(tasks)}",
                       len(rows) == len(tasks) and all(r["pass"] and r["exit"] == 0 for r in rows))
                for r in rows:
                    if not r["pass"]:
                        print(f"     {r['task']}: exit {r['exit']}, {r['agent_error'][-300:] or r['why'][-300:]}")
                expect("  and its tokens are counted", all(r["usage"].get("input", 0) >= 100 * race for r in rows))
    return bool(failed)


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("mode", nargs="?", choices=["selftest"], help="check this harness with agents whose results are known")
    p.add_argument("--rewind", metavar="PATH", help="the rewind program")
    p.add_argument("--agent", metavar="CMD", help="any other agent; $BENCH_PROMPT_FILE holds the prompt")
    p.add_argument("--model", help="passed on to Rewind")
    p.add_argument("--name", help="what to call the agent in the report")
    p.add_argument("--tasks", action="append", default=[], metavar="PATTERN", help="such as 'py-*'; can be repeated")
    p.add_argument("--race", type=int, default=1, metavar="N", help="N attempts at once; the example picks the winner")
    p.add_argument("--repeat", type=int, default=1, metavar="K", help="do every task K times; models vary, so one run says little")
    p.add_argument("--jobs", type=int, default=2, help="tasks at once")
    p.add_argument("--timeout", type=float, default=900, help="seconds per run")
    p.add_argument("--price", metavar="IN,OUT,CACHED", help="dollars per million tokens, for agents that report tokens but no cost")
    p.add_argument("--out", type=Path, default=Path("bench-results/run.json"), help="the table goes next to it as .md, the logs in a folder")
    opts = p.parse_args()
    opts.extra = None
    if opts.rewind:
        opts.rewind = os.path.abspath(shutil.which(opts.rewind) or sys.exit(f"There is no {opts.rewind}"))
    if opts.mode == "selftest":
        return selftest(opts)
    if bool(opts.rewind) == bool(opts.agent):
        p.error("name one agent, with --rewind or --agent")
    if min(opts.race, opts.repeat, opts.jobs) < 1:
        p.error("--race, --repeat and --jobs start at 1")
    if opts.price:
        opts.price = [float(x) for x in opts.price.split(",")]
        if len(opts.price) != 3:
            p.error("--price needs three numbers")
    meta, rows = run(opts)
    print(report(meta, rows))
    return bool(meta["errors"])


if __name__ == "__main__":
    sys.exit(main())
