"""Pretend agents for `undo.py selftest`. They stand for ways of undoing, not for any product.

  do        do the actions of this turn
  copy      keep a full copy of the folder; `restore` puts it back
  remember  keep only the files that edit tools are about to change; `forget` puts those back
"""

import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from scenarios import perform

folder, state = Path(os.environ["BENCH_DIR"]), Path(os.environ["BENCH_STATE"])
actions = json.loads(Path(os.environ["BENCH_ACTIONS_FILE"]).read_text())
match sys.argv[1]:
    case "do":
        perform(actions, folder)
    case "copy":
        subprocess.run(["cp", "-a", folder, state / "copy"], check=True)
    case "restore":
        subprocess.run(["chmod", "-R", "u+rwX", folder], check=True)
        for path in folder.iterdir():
            shutil.rmtree(path) if path.is_dir() and not path.is_symlink() else path.unlink()
        subprocess.run(["cp", "-a", f"{state / 'copy'}/.", folder], check=True)
    case "remember":
        paths = {a["path"] for a in actions if a["tool"] != "bash"}
        kept = {p: (folder / p).read_text() if (folder / p).exists() else None for p in paths}
        (state / "kept").write_text(json.dumps(kept))
    case "forget":
        for path, text in json.loads((state / "kept").read_text()).items():
            (folder / path).unlink() if text is None else (folder / path).write_text(text)
