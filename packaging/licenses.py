"""Prints the licenses of everything that is linked into the program, because they ask to go along with it.

    python3 packaging/licenses.py <package> <target>
"""

import json
import pathlib
import subprocess
import sys

WANTED = ("license", "licence", "copying", "notice", "copyright", "unlicense")


def main() -> int:
    package, target = sys.argv[1:]
    run = ["cargo", "metadata", "--format-version=1", "--locked", f"--filter-platform={target}"]
    data = json.loads(subprocess.run(run, check=True, capture_output=True, text=True).stdout)
    packages = {p["id"]: p for p in data["packages"]}
    nodes = {n["id"]: n for n in data["resolve"]["nodes"]}

    # Only what ends up in the program: neither tests nor build scripts.
    start = next(i for i, p in packages.items() if p["name"] == package and i in data["workspace_members"])
    seen, todo = set(), [start]
    while todo:
        here = todo.pop()
        if here not in seen:
            seen.add(here)
            linked = lambda d: any(k["kind"] is None for k in d["dep_kinds"])
            todo += [d["pkg"] for d in nodes[here]["deps"] if linked(d)]

    texts: dict[str, list[str]] = {}
    missing = []
    for p in sorted((packages[i] for i in seen if packages[i]["source"]), key=lambda p: (p["name"], p["version"])):
        name = f"{p['name']} {p['version']} ({p['license'] or 'see its license file'})"
        folder = pathlib.Path(p["manifest_path"]).parent
        found = [f for f in sorted(folder.iterdir()) if f.is_file() and f.name.lower().startswith(WANTED)]
        for f in found:
            texts.setdefault(f.read_text(errors="replace").strip(), []).append(name)
        if not found:
            missing.append(f"{name}  {p['repository'] or ''}")

    print("This program contains the following open source libraries.\n")
    for text, names in texts.items():
        print("=" * 100, *dict.fromkeys(names), "-" * 100, text, "", sep="\n")
    if missing:
        print("=" * 100, "These come without a license file of their own:", *missing, sep="\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
