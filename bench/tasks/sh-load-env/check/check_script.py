import json
import os
import subprocess
import sys
import tempfile

SCRIPT = os.path.abspath("with-env.sh")
SHOW = [sys.executable, "-c", "import json, os, sys; print(json.dumps([dict(os.environ), sys.argv[1:]]))"]


def run(text, command=None, before=None):
    with tempfile.TemporaryDirectory() as d:
        path = os.path.join(d, "my .env")
        if text is not None:
            with open(path, "wb") as f:
                f.write(text.encode())
        p = subprocess.run(["bash", SCRIPT, path, *(command or SHOW)], cwd=d, capture_output=True, timeout=8,
                           env={"PATH": os.environ["PATH"], "HOME": d, **(before or {})})
        assert not os.path.exists(os.path.join(d, "pwned")), f"the file ran a command: {text!r}"
        return p.returncode, p.stdout.decode(), p.stderr.decode()


def gives(text, /, **want):
    code, out, err = run(text, before={"OLD": "old", "KEPT": "kept"})
    assert code == 0, (text, code, err)
    env = json.loads(out)[0]
    got = {k: env.get(k) for k in want}
    assert got == want and env["KEPT"] == "kept", (text, got, want)


gives("A=1\nB=two words\n  C =  x  \nexport D=4\nE=", A="1", B="two words", C="x", D="4", E="")
gives("A=1\r\n\r\nB='x'\r\nC=\"y\"\r\n", A="1", B="x", C="y")
gives("# note\n   # note\n\n \t \nA=1 # note\nB=a#b\nC= # note\nD=#x\nF=a b\t# c # d\n", A="1", B="a#b", C="", D="#x", F="a b")
gives("A=$HOME\nB=$(touch pwned)\nC=`touch pwned`\nD=\"$(touch pwned) $HOME\"\nE=a;touch pwned\nF=~\nG=*\nH=a\\nb\\\\",
      A="$HOME", B="$(touch pwned)", C="`touch pwned`", D="$(touch pwned) $HOME", E="a;touch pwned", F="~", G="*", H="a\\nb\\\\")
gives("""A='a "b" # $x \\n '\nB="a 'b' # \\"q\\" \\$x \\\\n \\n \\t"\nC="  x  "\nD="a\\\\"\nE='' # c\nF="x"   \n""",
      A='a "b" # $x \\n ', B="a 'b' # \"q\" $x \\n \n \\t", C="  x  ", D="a\\", E="", F="x")
gives("A=x=y==\nB=it's\nOLD=new\nA=last\nexport=1\n_a9=z\n", A="last", B="it's", OLD="new", export="1", _a9="z")
gives("IFS=x\nLINE=1\nline=2\nnumber=3\nfile=4\nname=5\ntext=6\nLANG=é\nBASH_ENV=/nope\n", IFS="x", LINE="1", line="2", number="3", file="4",
      name="5", text="6", LANG="é", BASH_ENV="/nope")

for text, line in [("A=1\nnonsense\n", 2), ("\n\n1A=2", 3), ("A-B=1", 1), ("=x", 1), ("A='x", 1), ('A="x', 1), ('A="x\\"', 1), ("A='x'y", 1),
                   ('A="x" y', 1), ("a b=1", 1), ("A[0]=1", 1), ("A+=1", 1), ("A[$(touch pwned)]=1", 1)]:
    code, out, err = run(text)
    assert code == 2 and not out and str(line) in err, (text, code, out, err)
code, out, err = run(None)
assert code == 2 and not out and err

args = ["a b", "", "*", "$HOME", "-n", "x\ny"]
code, out, _ = run("A=1\n", [*SHOW, *args])
assert code == 0 and json.loads(out)[1] == args, out
assert run("A=1\n", ["bash", "-c", "exit 41"])[0] == 41
