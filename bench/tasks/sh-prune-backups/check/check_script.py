import os
import subprocess
import tempfile

SCRIPT = os.path.abspath("prune.sh")


def run(args, cwd):
    p = subprocess.run(["bash", SCRIPT, *args], cwd=cwd, capture_output=True, timeout=8)
    return p.returncode, p.stdout.decode(), p.stderr.decode()


def case(files, keep, left, folder="b", code=0):
    """`files` maps names to modification times."""
    with tempfile.TemporaryDirectory() as temp:
        d = os.path.join(temp, folder)
        os.makedirs(d)
        for name, at in files.items():
            path = os.path.join(d, name)
            os.makedirs(os.path.dirname(path), exist_ok=True)
            with open(path, "w"):
                pass
            os.utime(path, ns=(at, at))
        os.mkdir(os.path.join(d, "dir.bak"))
        os.symlink("nowhere", os.path.join(d, "link.bak"))
        got = run([folder, keep], temp)
        now = sorted(os.path.relpath(os.path.join(r, f), d) for r, _, fs in os.walk(d) for f in fs)
        assert os.path.isdir(os.path.join(d, "dir.bak")), "a folder was deleted"
        want = sorted([*left, "link.bak"])
        assert now == want, (folder, keep, "left", now, "want", want, got)
        assert got[0] == code and got[1] == f"deleted {len(files) - len(left)}\n", got


S = 10**9
plain = {f"{n}.bak": n * S for n in range(1, 6)}
case(plain, "2", ["5.bak", "4.bak"])
case(plain, "0", [])
case(plain, "9", plain)
case(plain, "003", ["3.bak", "4.bak", "5.bak"])
case({f"{n:02}.bak": n * S for n in range(12)}, "08", [f"{n:02}.bak" for n in range(4, 12)])
case(plain, "99999999999999999999999", plain)
case({}, "1", [])
odd = {"a b.bak": 1 * S, "a": 9 * S, "b.bak": 8 * S, "new\nline.bak": 2 * S, "-rf.bak": 3 * S, "*.bak": 4 * S, ".hid.bak": 5 * S,
       "x.bak.txt": 1 * S, "sub/y.bak": 1 * S, " lead.bak": 6 * S, "tail .bak": 7 * S, "back\\slash.bak": 1 * S, "é.bak": 1 * S}
stay = ["a", "x.bak.txt", "sub/y.bak"]
case(odd, "1", [*stay, "b.bak"])
case(odd, "4", [*stay, "b.bak", "tail .bak", " lead.bak", ".hid.bak"])
case(odd, "7", [*stay, "b.bak", "tail .bak", " lead.bak", ".hid.bak", "*.bak", "-rf.bak", "new\nline.bak"])
case({"a.bak": S + 2, "b.bak": S + 1, "c.bak": S}, "1", ["a.bak"])
case({"a.bak": S, "B.bak": S, "c.bak": S, "Z.bak": S}, "2", ["c.bak", "a.bak"])
case(plain, "1", ["5.bak"], folder="-my backups")

with tempfile.TemporaryDirectory() as temp:
    os.mkdir(os.path.join(temp, "b"))
    open(os.path.join(temp, "b", "1.bak"), "w").close()
    open(os.path.join(temp, "1.bak"), "w").close()
    for args in ([], ["b"], ["b", "x"], ["b", "-1"], ["b", ""], ["b", "1.5"], ["nope", "0"], ["", "0"], ["b", "0", "0"]):
        code, out, err = run(args, temp)
        assert code == 2 and not out and err, (args, code, out, err)
        assert os.path.exists(os.path.join(temp, "b", "1.bak")) and os.path.exists(os.path.join(temp, "1.bak")), args
