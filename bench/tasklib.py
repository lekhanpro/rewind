"""Loads the coding tasks and grades a folder against a hidden check. Shared by run.py and tasks/validate.py."""

import contextlib
import fnmatch
import json
import os
import shutil
import signal
import subprocess
import tempfile
import time
from dataclasses import dataclass
from pathlib import Path

TASKS = Path(__file__).resolve().parent / "tasks"
LIMIT = 10  # seconds a check may take
KILL_AFTER = 60  # generous, because the machine may be busy; validate.py enforces LIMIT


@dataclass(frozen=True)
class Task:
    name: str
    dir: Path
    title: str
    language: str
    kind: str
    needs: tuple
    check: tuple  # hidden from the agent
    example: tuple  # a command that shows the main problem; the agent gets it, and a race picks its winner with it

    @property
    def prompt(self):
        return (self.dir / "prompt.md").read_text()


@dataclass(frozen=True)
class Grade:
    passed: bool
    error: bool  # the check itself could not run, so it says nothing about the work
    seconds: float
    output: str


def load_tasks(patterns=()):
    tasks = []
    for file in sorted(TASKS.glob("*/task.json")):
        meta = json.loads(file.read_text())
        meta.update({k: tuple(meta[k]) for k in ("needs", "check", "example")})
        tasks.append(Task(name=file.parent.name, dir=file.parent, **meta))
    if patterns:
        for pattern in patterns:
            if not any(fnmatch.fnmatch(t.name, pattern) for t in tasks):
                raise SystemExit(f"No task matches {pattern!r}. There are: {', '.join(t.name for t in tasks)}")
        tasks = [t for t in tasks if any(fnmatch.fnmatch(t.name, p) for p in patterns)]
    return tasks


def missing(task):
    return [tool for tool in task.needs if not shutil.which(tool)]


@contextlib.contextmanager
def work_copy(task, overlay=None):
    """A fresh folder with the starting files, and `overlay` on top."""
    # Nothing in the path may tell the agent that this is a benchmark or which task it is.
    with tempfile.TemporaryDirectory(prefix="work-") as temp:
        folder = Path(temp) / "project"
        shutil.copytree(task.dir / "start", folder, symlinks=True)
        if overlay:
            shutil.copytree(overlay, folder, symlinks=True, dirs_exist_ok=True)
        yield folder


def run_group(command, **options):
    """Like subprocess.run with captured output, but a timeout or Ctrl+C ends children too. Returns (code, out, err),
    with code None after a timeout."""
    timeout = options.pop("timeout")
    process = subprocess.Popen(command, start_new_session=True, stdin=subprocess.DEVNULL,
                               stdout=subprocess.PIPE, stderr=subprocess.PIPE, **options)
    try:
        out, err = process.communicate(timeout=timeout)
        code = process.returncode
    except subprocess.TimeoutExpired:
        os.killpg(process.pid, signal.SIGKILL)
        out, err = process.communicate()
        code = None
    except BaseException:
        os.killpg(process.pid, signal.SIGKILL)
        process.wait()
        raise
    return code, out.decode(errors="replace"), err.decode(errors="replace")


def grade(task, folder, example=False):
    """Runs the hidden check, or the example, on a copy of `folder`, so that grading leaves the work as it was."""
    with tempfile.TemporaryDirectory(prefix="check-") as temp:
        copy = Path(temp) / "project"
        shutil.copytree(folder, copy, symlinks=True, ignore=shutil.ignore_patterns(".git"))
        for file in [] if example else (task.dir / "check").iterdir():
            target = copy / file.name
            # A link left here by the agent must not redirect the write.
            if target.is_symlink() or target.is_file():
                target.unlink()
            elif target.is_dir():
                shutil.rmtree(target)
            shutil.copy2(file, target)
        env = {**os.environ, "PYTHONDONTWRITEBYTECODE": "1", "GOFLAGS": "-mod=mod", "GOPROXY": "off", "GOTOOLCHAIN": "local",
               "GOWORK": "off", "TMPDIR": temp}
        command = task.example if example else task.check
        began = time.monotonic()
        try:
            code, out, err = run_group(command, cwd=copy, env=env, timeout=KILL_AFTER)
        except OSError as e:
            return Grade(False, True, 0, str(e))
        text = out + err + ("" if code is not None else f"\nstopped after {KILL_AFTER} s")
        return Grade(code == 0, code in (126, 127), time.monotonic() - began, text)


def warm_up(tasks):
    """Go compiles its standard library on first use, which should not count towards any check."""
    todo = [t for t in tasks if t.language == "go" and not missing(t)]
    for command in {t.check for t in todo}:
        task = next(t for t in todo if t.check == command)
        with work_copy(task, task.dir / "solution") as folder:
            for _ in range(2):
                grade(task, folder)
