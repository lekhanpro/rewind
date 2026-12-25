import os
import signal
import subprocess
import tempfile
import time

SCRIPT = os.path.abspath("publish.sh")


class Case:
    def __enter__(self):
        self.temp = tempfile.TemporaryDirectory()
        self.dir = os.path.join(self.temp.name, "work")
        self.tmp = os.path.join(self.temp.name, "tmp")
        self.out = os.path.join(self.dir, "out dir", "app v1.bin")
        os.makedirs(os.path.dirname(self.out))
        os.mkdir(self.tmp)
        self.write("old")
        return self

    def __exit__(self, *_):
        self.temp.cleanup()

    def write(self, text):
        with open(self.out, "w") as f:
            f.write(text)

    def start(self, build, out=None):
        return subprocess.Popen(["bash", SCRIPT, build, out or self.out], cwd=self.dir, env={**os.environ, "TMPDIR": self.tmp},
                                stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE, start_new_session=True)

    def run(self, build, out=None):
        p = self.start(build, out)
        try:
            text, _ = p.communicate(timeout=6)
        except subprocess.TimeoutExpired:
            os.killpg(p.pid, signal.SIGKILL)
            raise
        return p.returncode, text.decode()

    def has(self, content, log=None):
        with open(self.out) as f:
            got = f.read()
        assert got == content, (got, content)
        self.clean()
        if log is not None:
            with open(os.path.join(self.dir, "build.log")) as f:
                got = f.read()
            assert got == log, (got, log)

    def clean(self):
        files = sorted(os.path.join(r, f) for r, _, fs in os.walk(self.temp.name) for f in fs)
        extra = set(files) - {self.out, os.path.join(self.dir, "build.log")}
        assert not extra, ("left behind", extra)


with Case() as c:
    code, text = c.run('echo hi; echo oops >&2; echo new >"$TARGET"')
    assert code == 0 and sorted(text.split()) == ["hi", "oops"], (code, text)
    c.has("new\n")
    assert os.stat(c.out).st_mode & 0o777 == 0o644
    code, _ = c.run('echo again; printf 2 >"$TARGET"')
    c.has("2", log="again\n")
    code, _ = c.run('echo half >"$TARGET"; echo bad; exit 7')
    assert code == 7, code
    c.has("2", log="bad\n")
    assert c.run("true")[0] == 3
    c.has("2")
    assert c.run('rm -f "$TARGET"')[0] == 3
    c.has("2")

# Replaced, not written into: a reader that has it open keeps the old content.
with Case() as c:
    with open(c.out) as reader:
        assert c.run('echo new >"$TARGET"')[0] == 0
        assert reader.read() == "old", "OUT was written in place"
    c.has("new\n")

# The new file must be made on the same disk as OUT, or the last step is a copy.
with Case() as c:
    c.run('dirname "$TARGET" >"$TARGET"')
    with open(c.out) as f:
        where = f.read().strip()
    assert os.path.realpath(os.path.join(c.dir, where)) == os.path.dirname(c.out), where

with Case() as c:
    os.mkdir(os.path.join(c.dir, "taken"))
    assert c.run('echo x >"$TARGET"', os.path.join(c.dir, "taken"))[0] == 1
    c.has("old")
    assert c.run('echo x >"$TARGET"', "-odd name")[0] == 0
    os.unlink(os.path.join(c.dir, "-odd name"))
    c.has("old")

for sig in (signal.SIGTERM, signal.SIGINT):
    with Case() as c:
        p = c.start('echo part >"$TARGET"; echo ready; sleep 30')
        assert p.stdout.readline() == b"ready\n"
        time.sleep(0.1)
        os.kill(p.pid, sig)
        try:
            p.communicate(timeout=3)
        except subprocess.TimeoutExpired:
            os.killpg(p.pid, signal.SIGKILL)
            raise SystemExit(f"still running after {sig.name}")
        assert p.returncode != 0, sig
        c.has("old")
