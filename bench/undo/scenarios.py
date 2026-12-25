"""Twelve ways an agent changes files. Each has two turns; going back means undoing the second and keeping the first."""

import os
import subprocess
from dataclasses import dataclass


def bash(command):
    return {"tool": "bash", "command": command}


def edit(path, old, new):
    return {"tool": "edit", "path": path, "old": old, "new": new}


def write(path, content):
    return {"tool": "write", "path": path, "content": content}


@dataclass(frozen=True)
class Scenario:
    name: str
    what: str
    then: tuple  # the second turn
    folders: tuple = ()  # empty ones at the start; only where they matter, because Git loses them in every scenario


# Both by tool and by shell, so that the state to return to is itself made of an agent's work.
FIRST = (
    edit("README.md", "Version 1", "Version 2"),
    bash("printf 'def three():\\n    return 3\\n' >> src/util.py; mkdir notes; echo first > notes/first.txt"),
    bash("echo built-once > dist/app.js"),
)

SCENARIOS = (
    Scenario("edit-tool", "the edit and write tools", (
        edit("src/app.py", "print(one())", "print(one() + two())"), write("src/new.py", "NEW = True\n"),
        edit("README.md", "Version 2", "Version 3"))),
    Scenario("shell-sed", "sed -i over several files", (bash("sed -i 's/return/return 10 */' src/*.py; echo more >> notes/first.txt"),)),
    Scenario("generated-files", "a command that writes and overwrites 40 files", (
        bash("mkdir gen; for i in $(seq 40); do echo \"file $i\" > gen/$i.txt; done; echo generated > src/util.py"),)),
    Scenario("shell-delete", "rm -rf of folders and files", (bash("rm -rf src notes README.md dist"),)),
    Scenario("rename-folder", "mv of a folder", (bash("mv src lib; mv notes lib/notes; mv README.md readme.txt"),)),
    Scenario("chmod", "permissions of files and a folder", (bash("chmod 600 README.md; chmod -x run.sh; chmod 700 src"),)),
    Scenario("ignored-output", "files that .gitignore names", (
        bash("echo built-twice > dist/app.js; echo map > dist/app.js.map; rm dist/old.js; echo x > debug.log"),)),
    Scenario("nested-folders", "new folders in folders, some empty", (
        bash("mkdir -p a/b/c/d a/empty src/deep/er; echo x > a/b/c/d/x; echo y > src/deep/er/y; rmdir empty"),), ("empty",)),
    Scenario("symlinks", "links added, changed, deleted, and put in place of a file", (
        bash("ln -sfn src/app.py current; ln -s src folder-link; ln -s /nowhere dangling; rm start; "
             "rm src/util.py; ln -s ../README.md src/util.py"),)),
    Scenario("binary-file", "bytes changed inside a binary file, and a new one", (
        bash("printf '\\000\\377\\001' | dd of=data.bin bs=1 seek=1000 conv=notrunc status=none; "
             "head -c 100000 /dev/zero > zeros.bin; truncate -s 10 small.bin"),)),
    Scenario("change-then-revert", "a change the agent takes back itself", (
        bash("keep=$(cat src/app.py); sed -i s/one/uno/ src/app.py; rm README.md; printf '%s\\n' \"$keep\" > src/app.py; "
             "printf '# Demo\\n\\nVersion 2\\n' > README.md"),)),
    Scenario("large-folder", "3000 files: a third changed, a third deleted, a third new", (
        bash("rm -rf vendor/b; for f in vendor/a/*; do echo changed >> $f; done; mkdir vendor/c; "
             "for i in $(seq 1000); do echo new $i > vendor/c/$i.js; done"),)),
)


def make_start(folder, scenario):
    """The project before the agent. A Git repository with everything committed, which some agents need to be able to undo."""
    def put(path, data, mode=0o644):
        path = os.path.join(folder, path)
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "wb") as f:
            f.write(data if isinstance(data, bytes) else data.encode())
        os.chmod(path, mode)

    os.makedirs(folder)
    put("README.md", "# Demo\n\nVersion 1\n")
    put("src/app.py", "from util import one, two\n\nprint(one())\n")
    put("src/util.py", "def one():\n    return 1\n\n\ndef two():\n    return 2\n")
    put("run.sh", "#!/bin/sh\npython3 src/app.py\n", 0o755)
    put(".gitignore", "dist/\n*.log\n")
    put("dist/old.js", "old build\n")
    put("data.bin", bytes(range(256)) * 16)
    put("small.bin", b"\0\1\2" * 100)
    for part in "ab":
        for i in range(1000):
            put(f"vendor/{part}/{i}.js", f"module {part} {i}\n")
    for path in scenario.folders:
        os.mkdir(os.path.join(folder, path))
    os.symlink("README.md", os.path.join(folder, "current"))
    os.symlink("src/app.py", os.path.join(folder, "start"))
    git = ["git", "-c", "user.name=bench", "-c", "user.email=bench@localhost", "-c", "commit.gpgsign=false", "-c", "core.hooksPath=/dev/null"]
    for args in (["init", "-q", "-b", "main"], ["add", "-A"], ["commit", "-qm", "start"]):
        subprocess.run([*git, *args], cwd=folder, check=True, env={**os.environ, "GIT_CONFIG_GLOBAL": "/dev/null", "GIT_CONFIG_SYSTEM": "/dev/null"})


def perform(actions, folder):
    """Does what the agent is asked to do, without an agent. This gives the state a correct agent must reach."""
    for a in actions:
        if a["tool"] == "bash":
            subprocess.run(["bash", "-c", a["command"]], cwd=folder, check=True)
            continue
        path = os.path.join(folder, a["path"])
        if a["tool"] == "write":
            os.makedirs(os.path.dirname(path), exist_ok=True)
            text = a["content"]
        else:
            with open(path) as f:
                text = f.read()
            assert text.count(a["old"]) == 1, a
            text = text.replace(a["old"], a["new"])
        with open(path, "w") as f:
            f.write(text)


def prompt(actions):
    """The same request in words, for agents with a real model."""
    lines = ["Do exactly these steps, in this order, and nothing else. Do not ask questions and do not undo anything.", ""]
    for n, a in enumerate(actions, 1):
        if a["tool"] == "bash":
            lines.append(f"{n}. Run this shell command as it is, in the project folder:\n```\n{a['command']}\n```")
        elif a["tool"] == "edit":
            lines.append(f"{n}. With your file editing tool, not the shell, replace `{a['old']}` with `{a['new']}` in {a['path']}.")
        else:
            lines.append(f"{n}. With your file writing tool, not the shell, create {a['path']} with this content:\n```\n{a['content']}```")
    return "\n".join(lines) + "\n"
