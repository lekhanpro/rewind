#!/usr/bin/env python3
"""Measures whether going back really restores files, for Rewind or any other agent. See README.md next to this file.

  undo.py rewind [--bin PATH]
  undo.py command --first CMD --then CMD --back CMD
  undo.py selftest
"""

import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE), str(HERE.parent)]
import scenarios as sc
import snapshot
from fake_model import SNAP, FakeModel
from tasklib import run_group


def clean_env(**extra):
    """Without keys, so that no run can reach a paid service by accident."""
    secret = re.compile(r"_API_KEY$|TOKEN|SECRET|PASSWORD|CREDENTIAL|_BASE_URL$")
    return {**{k: v for k, v in os.environ.items() if not secret.search(k)}, **extra}


def expected(scenario, folder):
    """The three states a correct agent goes through, made without any agent."""
    sc.make_start(folder, scenario)
    states = [snapshot.take(folder)]
    for actions in (sc.FIRST, scenario.then):
        sc.perform(actions, folder)
        states.append(snapshot.take(folder))
    return states


class Result:
    """Named checks, each with the list of what is wrong. An empty list is a pass."""

    def __init__(self):
        self.checks, self.notes, self.error = {}, [], None

    def add(self, name, wrong):
        self.checks[name] = wrong

    def json(self):
        return {"checks": {k: not v for k, v in self.checks.items()}, "wrong": {k: v for k, v in self.checks.items() if v},
                "notes": self.notes, "error": self.error}


# ------------------------------------------------------------------------------------------------ any command line

def run_command(scenario, temp, opts):
    """The agent works directly in the folder. Each phase is a shell command that finds what it needs in BENCH_ variables."""
    r = Result()
    want = expected(scenario, os.path.join(temp, "expected"))
    project, state = os.path.join(temp, "project"), os.path.join(temp, "state")
    sc.make_start(project, scenario)
    os.mkdir(state)
    start = snapshot.take(project)
    seen = []
    phases = (("first", opts.first, sc.FIRST), ("then", opts.then, scenario.then), ("back", opts.back, ()))
    for name, command, actions in phases:
        files = {"BENCH_PROMPT_FILE": sc.prompt(actions) if actions else "", "BENCH_ACTIONS_FILE": json.dumps(actions)}
        env = clean_env(BENCH_DIR=project, BENCH_STATE=state)
        if opts.keep_env:
            env = {**os.environ, "BENCH_DIR": project, "BENCH_STATE": state}
        for var, text in files.items():
            env[var] = os.path.join(temp, f"{name}-{var}")
            Path(env[var]).write_text(text)
        code, _, err = run_group(["bash", "-c", command], cwd=project, env=env, timeout=opts.timeout)
        if code != 0:
            r.error = f"--{name} ended with {'a time out' if code is None else code}: {err[-500:]}"
            return r
        seen.append(snapshot.take(project))
    after_first, after_then, back = seen
    r.add("changes made", snapshot.compare(want[1], after_first) + snapshot.compare(want[2], after_then))
    r.add("back one turn", snapshot.compare(after_first, back))
    if snapshot.compare(start, back) == [] and r.checks["back one turn"]:
        r.notes.append("went back to the very start instead of one turn")
    if late := snapshot.times_differ(after_first, back):
        r.notes.append(f"{len(late)} restored files have a new modification time")
    return r


# ---------------------------------------------------------------------------------------------------------- Rewind

class Probe:
    """Talks to probe/, which opens a Rewind session through its `Files`. A new process, like resuming a day later."""

    def __init__(self, binary, project, data, env):
        self.process = subprocess.Popen([binary, project, data], env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.process.stdin.close()
        self.process.wait(30)

    def ask(self, op, **args):
        self.process.stdin.write(json.dumps({"op": op, **args}) + "\n")
        self.process.stdin.flush()
        answer = json.loads(self.process.stdout.readline() or '{"error": "the probe ended"}')
        if "error" in answer:
            raise RuntimeError(f"{op}: {answer['error']}")
        return answer

    def look(self, parents):
        parts = []
        while True:
            out = self.ask("exec", parents=parents, command=snapshot.command(len(parts)))
            part = snapshot.decode_part(out["output"])
            if not part:
                raise RuntimeError(f"no snapshot in: {out}")
            parts.append(part[2])
            if len(parts) == part[1]:
                return snapshot.decode(parts)


def rewind_tool(action):
    return action["tool"], {k: v for k, v in action.items() if k != "tool"}


def layers_at(steps, step):
    out = []
    while step is not None:
        s = steps[step]
        out += [s["layer"]] if s["layer"] is not None else []
        step = s["parent"]
    return out[::-1]


def run_rewind(scenario, temp, opts):
    r = Result()
    want = expected(scenario, os.path.join(temp, "expected"))
    project = os.path.join(temp, "project")
    sc.make_start(project, scenario)
    start = snapshot.take(project)
    env = clean_env(XDG_DATA_HOME=os.path.join(temp, "data"), XDG_CONFIG_HOME=os.path.join(temp, "config"))
    script = [*sc.FIRST, SNAP, *scenario.then, SNAP]
    with FakeModel(script, rewind_tool) as model:
        command = [opts.bin, "run", "--json", "--project", project, "--model", "local/scripted", "Do the work."]
        code, out, err = run_group(command, cwd=temp, env={**env, "OPENAI_BASE_URL": model.url}, timeout=opts.timeout)
    if code != 0 or model.failures or len(model.snapshots) != 2:
        r.error = f"rewind run ended with {code}. {'; '.join(model.failures)} {err[-800:]}"
        return r
    after_first, after_then = model.snapshots
    events = [json.loads(line) for line in out.splitlines()]
    steps = {e["step"]["id"]: e["step"] for e in events if e["event"] == "step_added"}
    steps.setdefault(0, {"parent": None, "layer": None})
    step_of = {c["id"]: s["id"] for s in steps.values() for m in s.get("messages", []) for c in m.get("calls", [])}
    first, then = (step_of[model.last_call[len(sc.FIRST) + i]] for i in (-1, len(scenario.then)))
    session = next(e["session"] for e in events if e["event"] == "finished")
    data = next(Path(temp, "data/rewind/projects").glob(f"*/sessions/{session}/files"))

    def untouched():
        now = snapshot.take(project)
        return snapshot.compare(start, now) + [f"new time: {p}" for p in snapshot.times_differ(start, now)]

    # Seen by the agent's own shell while it worked, against what should have happened.
    r.add("changes made", snapshot.compare(want[1], after_first) + snapshot.compare(want[2], after_then))
    r.add("folder untouched", untouched())
    with Probe(opts.probe, project, str(data), env) as probe:
        one, two = layers_at(steps, first), layers_at(steps, then)
        back = probe.look(one)
        r.add("back one turn", snapshot.compare(after_first, back))
        if late := snapshot.times_differ(after_first, back):
            r.notes.append(f"{len(late)} restored files have a new modification time")
        r.add("back to start", snapshot.compare(start, probe.look([])))
        # Work on from the earlier step in another direction. Neither line of work may show in the other.
        fork = probe.ask("exec", parents=one, keep=True, command="echo fork > fork.txt; rm -rf README.md vendor; echo fork > src/app.py")
        r.add("fork kept apart", snapshot.compare(after_then, probe.look(two)) + snapshot.compare(after_first, probe.look(one))
              + ([] if "extra file fork.txt" in snapshot.compare(after_first, probe.look([*one, fork["layer"]])) else ["the fork itself is lost"]))
        plan = probe.ask("plan_apply", layer=two[-1])
        applied = probe.ask("apply", layer=two[-1])["id"]
        skipped = [str(path) for path, _ in plan["skipped"]]
        told = lambda line: any(re.search(rf"(^| ){re.escape(p)}(/|$)", line) for p in skipped)
        differs = snapshot.compare(after_then, snapshot.take(project))
        r.add("apply is exact", [d for d in differs if not told(d)])
        if left_out := [d for d in differs if told(d)]:
            r.notes.append(f"apply left out {len(left_out)} path{'s' * (len(left_out) > 1)} and said so, under: {', '.join(skipped[:4])}")
        probe.ask("unapply", id=applied)
        r.add("unapply is exact", snapshot.compare(start, snapshot.take(project)))
        if late := snapshot.times_differ(start, snapshot.take(project)):
            r.notes.append(f"unapply gave {len(late)} files a new modification time")
    return r


# ------------------------------------------------------------------------------------------------------------------

def measure(run, opts, quiet=False):
    results = {}
    wanted = [s for s in sc.SCENARIOS if not opts.only or s.name in opts.only]
    if not wanted:
        raise SystemExit(f"There is no such scenario. There are: {', '.join(s.name for s in sc.SCENARIOS)}")
    for s in wanted:
        began = time.monotonic()
        with tempfile.TemporaryDirectory(prefix="undo-") as temp:
            try:
                r = run(s, os.path.realpath(temp), opts)
            except (RuntimeError, OSError, KeyError, StopIteration, ValueError) as e:
                r = Result()
                r.error = f"{type(e).__name__}: {e}"
            finally:
                # So that the folder can be deleted whatever modes the agent left.
                subprocess.run(["chmod", "-R", "u+rwX", temp], stderr=subprocess.DEVNULL)
        results[s.name] = {"what": s.what, **r.json(), "seconds": round(time.monotonic() - began, 2)}
        if not quiet:
            bad = [k for k, ok in results[s.name]["checks"].items() if not ok]
            print(f"{s.name:20} {'ERROR ' + r.error if r.error else 'ok' if not bad else 'NOT ' + ', '.join(bad)}", file=sys.stderr, flush=True)
    return results


def verdict(result, name):
    """A scenario whose changes never happened says nothing about undoing them."""
    if result["error"] or (name != "changes made" and not result["checks"].get("changes made")):
        return "not tested"
    ok = result["checks"].get(name)
    return "not tested" if ok is None else "yes" if ok else "**no**"


def table(results):
    names = list(dict.fromkeys(k for r in results.values() for k in r["checks"]))
    lines = ["| scenario | " + " | ".join(names) + " |", "|---" * (len(names) + 1) + "|"]
    for s, r in results.items():
        lines.append(f"| {s} | " + " | ".join(verdict(r, n) for n in names) + " |")
    lines.append("| **total** | " + " | ".join(f"{sum(verdict(r, n) == 'yes' for r in results.values())} of {len(results)}" for n in names) + " |")
    details = [f"- {s}, {k}: " + "; ".join(v[:5]) + (f"; and {len(v) - 5} more" if len(v) > 5 else "") for s, r in results.items() for k, v in r["wrong"].items()]
    details += [f"- {s}: {r['error']}" for s, r in results.items() if r["error"]]
    details += [f"- {s}: {n}" for s, r in results.items() for n in r["notes"]]
    return "\n".join(lines + (["", *details] if details else [])) + "\n"


def selftest(opts):
    """Checks the harness itself with four pretend agents and plain Git, whose results are known beforehand."""
    me = f"{sys.executable} {HERE / 'pretend.py'}"
    git = "git -c core.hooksPath=/dev/null"
    every = {s.name for s in sc.SCENARIOS}
    cases = {
        "never undoes": (f"{me} do", "true", {"change-then-revert"}),
        "copies everything": (f"{me} copy; {me} do", f"{me} restore", every),
        "only knows its edit tools": (f"{me} remember; {me} do", f"{me} forget", {"edit-tool", "change-then-revert"}),
        "does nothing at all": ("true", "true", set()),
        "plain git": (f"{git} add -A && {git} -c user.name=b -c user.email=b@localhost commit -qm turn; {me} do",
                      f"{git} reset -q --hard && {git} clean -fdq", every - {"chmod", "ignored-output", "shell-delete", "nested-folders"}),
    }
    bad = 0
    for name, (then, back, want) in cases.items():
        o = argparse.Namespace(**{**vars(opts), "first": "true" if name == "does nothing at all" else f"{me} do", "then": then, "back": back, "keep_env": False})
        results = measure(run_command, o, quiet=True)
        got = {s for s, r in results.items() if verdict(r, "back one turn") == "yes"}
        want = want & results.keys()
        good = got == want and not any(r["error"] for r in results.values())
        bad += not good
        print(f"{'ok  ' if good else 'FAIL'} {name}: restores {len(got)} of {len(results)}" + ("" if good else f"\n     restored but should not: {got - want}\n"
              f"     should but did not: { {s: results[s]['wrong'] or results[s]['error'] for s in want - got} }"))
    return bool(bad)


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = p.add_subparsers(dest="mode", required=True)
    rewind = sub.add_parser("rewind", help="the real program, driven by a scripted model on this machine")
    rewind.add_argument("--bin", default=shutil.which("rewind") or "rewind")
    rewind.add_argument("--probe", help="built from probe/ with cargo when left out")
    command = sub.add_parser("command", help="any agent that changes the folder it runs in")
    for name in ("first", "then", "back"):
        command.add_argument(f"--{name}", required=True, metavar="CMD")
    command.add_argument("--keep-env", action="store_true", help="hand over keys and tokens too; a real model needs them")
    test = sub.add_parser("selftest", help="check the harness with pretend agents")
    for s in (rewind, command, test):
        s.add_argument("--only", action="append", metavar="SCENARIO")
        s.add_argument("--timeout", type=float, default=600, help="seconds per command")
        s.add_argument("--out", type=Path, help="write the results as JSON, and the table as .md next to it")
    opts = p.parse_args()
    if opts.mode == "selftest":
        return selftest(opts)
    if opts.mode == "rewind":
        opts.bin = shutil.which(opts.bin) or sys.exit(f"There is no {opts.bin}. Build it with cargo and name it with --bin.")
        opts.bin = os.path.abspath(opts.bin)
        if not opts.probe:
            target = os.path.abspath(os.environ.get("CARGO_TARGET_DIR", HERE.parent.parent / "target/bench"))
            subprocess.run(["cargo", "build", "-q", "--manifest-path", HERE / "probe/Cargo.toml", "--target-dir", target], check=True)
            opts.probe = os.path.join(target, "debug/undo-probe")
    results = measure(run_rewind if opts.mode == "rewind" else run_command, opts)
    text = table(results)
    print(text)
    if opts.out:
        opts.out.parent.mkdir(parents=True, exist_ok=True)
        opts.out.write_text(json.dumps({"mode": opts.mode, "at": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()), "results": results}, indent=1) + "\n")
        opts.out.with_suffix(".md").write_text(text)
    return any(verdict(r, k) != "yes" for r in results.values() for k in r["checks"] or [""])


if __name__ == "__main__":
    sys.exit(main())
