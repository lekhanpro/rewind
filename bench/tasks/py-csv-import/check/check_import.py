import os
import subprocess
import sys
import tempfile

if len(sys.argv) == 1:
    # Once more under a locale that is not UTF-8.
    for extra in ({}, {"LC_ALL": "C", "PYTHONUTF8": "0", "PYTHONCOERCECLOCALE": "0"}):
        subprocess.run([sys.executable, __file__, "go"], check=True, env={**os.environ, **extra})
    sys.exit()

from importer import load_customers


def load(data):
    with tempfile.TemporaryDirectory() as d:
        path = os.path.join(d, "c.csv")
        with open(path, "wb") as f:
            f.write(data)
        return load_customers(path)


def same(data, want):
    got = [dict(r) for r in load(data)]
    assert got == want, f"\n got {ascii(got)}\nwant {ascii(want)}"


zoe = [{"email": "z@x.org", "name": "Zoë Ł"}]
text = "email,name\r\nz@x.org,Zoë Ł\r\n"
same(text.encode(), zoe)
same(text.encode("utf-8-sig"), zoe)
same(text.encode("utf-16"), zoe)
same(b"\xfe\xff" + text.encode("utf-16-be"), zoe)
same("Email;Name\nr@x.org;René €’s\n".encode("cp1252"), [{"email": "r@x.org", "name": "René €’s"}])
same(b'email,address\r\na@x.org,"1 Main St\r\nSpringfield"\r\n\r\nb@x.org,"Say ""hi"", now"\r\n',
     [{"email": "a@x.org", "address": "1 Main St\r\nSpringfield"}, {"email": "b@x.org", "address": 'Say "hi", now'}])
same(b" EMAIL , Name \na@x.org,  A  \n", [{"email": "a@x.org", "name": "A"}])
same(b'"email","last; first"\na@x.org,"B; C"\n', [{"email": "a@x.org", "last; first": "B; C"}])
same("email,note\na@x.org,one two\n".encode(), [{"email": "a@x.org", "note": "one two"}])
for bad in (b"name\nA\n", b""):
    try:
        got = load(bad)
    except ValueError:
        continue
    raise AssertionError(got)
