"""A language server for tests. A line "BAD text" is an error, "WARN text" a warning, and "USE name" an error unless
some file has a line "DEF name". "SYNTAX" is an error that hides all others in the file. Words given as arguments change how it behaves:
pull: only answers questions. whole: speaks about all files. slow: takes a second for each answer. mute: never says that
a file is clean. nosearch: cannot look for names in all files. noversion. shout: writes a lot to stderr. work: reports work for 700 ms after a change, then publishes.
"""
import json, os, sys, threading, time, urllib.parse

ARGS = sys.argv[1:]
ROOT = os.getcwd()
docs = {}
lock = threading.Lock()
turn = 0

def send(message):
    message["jsonrpc"] = "2.0"
    body = json.dumps(message).encode()
    with lock:
        sys.stdout.buffer.write(b"Content-Length: %d\r\n\r\n" % len(body) + body)
        sys.stdout.buffer.flush()

def path_of(uri):
    return urllib.parse.unquote(uri[len("file://"):])

def uri_of(path):
    return "file://" + urllib.parse.quote(path)

def text_of(path):
    if path in docs:
        return docs[path][1]
    with open(path) as f:
        return f.read()

def files():
    for top, dirs, names in os.walk(ROOT):
        for name in names:
            if name.endswith(".fk"):
                yield os.path.join(top, name)

def problems(path):
    out = []
    defined = set()
    for other in set(files()) | set(docs):
        defined |= {l[4:].strip() for l in text_of(other).split("\n") if l.startswith("DEF ")}
    for n, line in enumerate(text_of(path).split("\n")):
        kind, _, text = line.partition(" ")
        if kind == "BAD" or kind == "WARN" or (kind == "USE" and text not in defined):
            out.append({
                "range": {"start": {"line": n, "character": 4}, "end": {"line": n, "character": 5}},
                "severity": 2 if kind == "WARN" else 1,
                "code": kind,
                "source": "fake",
                "message": text or "nothing",
            })
        if kind == "SYNTAX":
            out = [{"range": {"start": {"line": n, "character": 0}}, "severity": 1, "source": "fake", "message": "syntax"}]
            break
        if kind == "DIE":
            sys.stderr.write("Error: this is the end\n")
            sys.stderr.flush()
            os._exit(3)
    return out

said = {}

def publish(mine):
    if "work" in ARGS:
        send({"id": "w%d" % mine, "method": "window/workDoneProgress/create", "params": {"token": mine}})
        send({"method": "$/progress", "params": {"token": mine, "value": {"kind": "begin", "title": "t"}}})
        time.sleep(0.7)
    if "slow" in ARGS:
        time.sleep(1)
    if mine == turn:
        for path in sorted(files()) if "whole" in ARGS else list(docs):
            found = problems(path)
            if "mute" in ARGS and not found and not said.get(path):
                continue
            said[path] = found
            params = {"uri": uri_of(path), "diagnostics": found}
            if path in docs and "noversion" not in ARGS:
                params["version"] = docs[path][0]
            send({"method": "textDocument/publishDiagnostics", "params": params})
    if "work" in ARGS:
        send({"method": "$/progress", "params": {"token": mine, "value": {"kind": "end"}}})

def places(name, kinds):
    """Every line of one of these kinds about this name."""
    out = []
    for path in sorted(set(files()) | set(docs)):
        for n, line in enumerate(text_of(path).split("\n")):
            kind, _, text = line.partition(" ")
            if kind in kinds and (name is None or text == name):
                start = {"line": n, "character": len(kind) + 1}
                out.append((text, {"uri": uri_of(path), "range": {"start": start, "end": start}}))
    return out

def answer(method, params):
    if method == "workspace/symbol":
        return [{"name": t, "kind": 12, "location": p} for t, p in places(None, ["DEF"]) if params["query"] in t]
    path = path_of(params["textDocument"]["uri"])
    assert path in docs, "it is not open"
    if method == "textDocument/documentSymbol":
        mine = [(t, p) for t, p in places(None, ["DEF"]) if path_of(p["uri"]) == path]
        return [{"name": t, "kind": 12, "selectionRange": p["range"], "range": p["range"]} for t, p in mine]
    at = params["position"]
    line = text_of(path).split("\n")[at["line"]]
    # Counted in UTF-16, as nothing else was agreed on.
    before = line.encode("utf-16-le")[:at["character"] * 2].decode("utf-16-le")
    kind, _, name = line.partition(" ")
    if before.strip() != kind:
        return None
    if method == "textDocument/definition":
        return [p for _, p in places(name, ["DEF"])] + ([{"uri": "file:///usr/lib/x.fk", "range": {"start": {"line": 4, "character": 0}}}] if name == "far" else [])
    if method == "textDocument/references":
        return [p for _, p in places(name, ["USE"])]
    if method == "textDocument/hover":
        return {"contents": {"kind": "plaintext", "value": "the thing " + name}}

def changed():
    global turn
    turn += 1
    if "pull" not in ARGS:
        threading.Thread(target=publish, args=(turn,), daemon=True).start()

if "shout" in ARGS:
    sys.stderr.write("x" * 1000000)
    sys.stderr.flush()
if "refuse" in ARGS:
    sys.stderr.write("error: Unknown binary 'fake' in official toolchain\n")
    sys.exit(1)

while True:
    size = 0
    while True:
        line = sys.stdin.buffer.readline()
        if not line:
            sys.exit(0)
        if line.startswith(b"Content-Length:"):
            size = int(line.split(b":")[1])
        if line == b"\r\n":
            break
    m = json.loads(sys.stdin.buffer.read(size))
    method, params = m.get("method"), m.get("params") or {}
    if method == "initialize":
        assert params["processId"] is None
        if "hang" in ARGS:
            time.sleep(1000)
        caps = {"textDocumentSync": 1}
        if "pull" in ARGS:
            caps["diagnosticProvider"] = {"interFileDependencies": True, "workspaceDiagnostics": False}
        caps.update(definitionProvider=True, referencesProvider={}, hoverProvider=True, documentSymbolProvider=True)
        caps["workspaceSymbolProvider"] = "nosearch" not in ARGS
        send({"id": m["id"], "result": {"capabilities": caps}})
        send({"id": "c", "method": "workspace/configuration", "params": {"items": [{"section": "a.b"}]}})
    elif method == "initialized":
        if "whole" in ARGS:
            changed()
    elif method == "textDocument/didOpen":
        d = params["textDocument"]
        assert path_of(d["uri"]) not in docs, "opened twice"
        docs[path_of(d["uri"])] = (d["version"], d["text"])
        changed()
    elif method == "textDocument/didChange":
        d = params["textDocument"]
        assert docs[path_of(d["uri"])][0] < d["version"]
        docs[path_of(d["uri"])] = (d["version"], params["contentChanges"][0]["text"])
        changed()
    elif method == "textDocument/didClose":
        del docs[path_of(params["textDocument"]["uri"])]
        changed()
    elif method == "workspace/didChangeWatchedFiles":
        for c in params["changes"]:
            assert os.path.exists(path_of(c["uri"])) == (c["type"] != 3), "the files are not there yet"
        changed()
    elif method in ("workspace/symbol", "textDocument/documentSymbol", "textDocument/definition", "textDocument/references", "textDocument/hover"):
        if "retry" in ARGS and not said.get(method):
            said[method] = True
            send({"id": m["id"], "error": {"code": -32801, "message": "content modified"}})
        else:
            send({"id": m["id"], "result": answer(method, params)})
    elif method == "textDocument/diagnostic":
        if "slow" in ARGS:
            time.sleep(1)
        path = path_of(params["textDocument"]["uri"])
        if turn % 3 == 1 and "retry" in ARGS:
            turn += 1
            send({"id": m["id"], "error": {"code": -32802, "message": "again"}})
        else:
            send({"id": m["id"], "result": {"kind": "full", "items": problems(path)}})
