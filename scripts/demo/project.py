"""The sample project: a small cart in Python with one bug, in a git repository of somebody called Sam, the one that `rewind demo` works on.
With everything around it that Rewind reads: instructions, a command, a skill, an agent, hooks, a workflow and an MCP server."""

import hashlib
import json
import os
import shutil
import subprocess
from pathlib import Path

HOME = Path("/home/sam")
SOURCE = Path("/demo/scripts/demo/shop")
RULE = "RULE-7: prices are whole cents, never fractions."


def git(at, *args):
    who = ["-c", "user.name=Sam", "-c", "user.email=sam@workshop.invalid", "-c", "init.defaultBranch=main"]
    subprocess.run(["git", *who, *args], cwd=at, check=True, capture_output=True, env={"HOME": str(HOME), "PATH": "/usr/bin:/bin"})


def make(name, extras=False):
    """A fresh copy below the home folder."""
    at = HOME / name
    at.mkdir(parents=True)
    for f in sorted(SOURCE.iterdir()):
        shutil.copyfile(f, at / f.name)
    # Something that is not text, something that may be run, and something git does not see: they must come back as well.
    (at / "logo.bin").write_bytes(bytes(range(256)) * 8)
    (at / "deploy.sh").write_text("#!/bin/sh\necho nothing to deploy\n")
    (at / "deploy.sh").chmod(0o755)
    (at / ".gitignore").write_text("__pycache__/\n*.log\n")
    (at / "old.log").write_text("ignored by git, kept by Sam\n")
    if extras:
        everything(at)
    git(at, "init", "-q")
    git(at, "add", ".")
    git(at, "commit", "-qm", "A cart with discounts")
    return at


def everything(at):
    def put(path, text):
        f = at / path
        f.parent.mkdir(parents=True, exist_ok=True)
        f.write_text(text)

    put("AGENTS.md", f"# How we work here\n\n{RULE}\n\nTests: `python3 -m unittest`\n")
    put(".rewind/commands/prices.md", "---\ndescription: Look over the prices\nargument-hint: <what>\n---\nPRICES-COMMAND: look over the prices of $ARGUMENTS.\n")
    put(".rewind/skills/receipts/SKILL.md", "---\nname: receipts\ndescription: How receipts are made in this shop\n---\nRECEIPTS-SKILL: run receipt.py.\n")
    put(".rewind/agents/reviewer.md", "---\nname: reviewer\ndescription: Reads a change and looks for mistakes\ntools: Read, Grep\n---\nYou review code for this shop.\n")
    hook = lambda command, **more: [{"hooks": [{"type": "command", "command": command, **more}]}]
    put(".rewind/hooks.json", json.dumps({"hooks": {
        "after_tool": [{"matcher": "Write|Edit", "hooks": [{"type": "command", "command": "echo touched >> hook-in-the-sandbox.txt"}]}],
        "finish": hook("echo finished >> /tmp/hook-outside.txt")}}, indent=1))


def config(text):
    at = HOME / ".config/rewind/config.toml"
    at.parent.mkdir(parents=True, exist_ok=True)
    at.write_text(text)
    return at


def hashes(at, git=False):
    """Every file with its hash and rights: {path: (sha256, mode)}. Folders and links count as well."""
    out = {}
    for folder, dirs, files in os.walk(at):
        if not git and ".git" in dirs:
            dirs.remove(".git")
        for n in sorted(dirs + files):
            f = Path(folder) / n
            s = f.lstat()
            what = "folder" if f.is_dir() and not f.is_symlink() else "link " + os.readlink(f) if f.is_symlink() else hashlib.sha256(f.read_bytes()).hexdigest()
            out[str(f.relative_to(at))] = (what, oct(s.st_mode & 0o7777))
    return out


def changed(a, b):
    return sorted(k for k in a.keys() | b.keys() if a.get(k) != b.get(k))
