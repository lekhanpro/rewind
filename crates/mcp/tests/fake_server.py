"""A fake MCP server on stdio. The first argument picks how it behaves, the second is a folder for its notes."""
import json, os, signal, subprocess, sys, time

mode, folder = sys.argv[1], sys.argv[2]
MODERN = "2026-07-28"
modern_modes = {"modern", "input", "listen"}
modern = mode in modern_modes
greeted = False
tools = [{"name": n, "description": n, "inputSchema": {"type": "object", "properties": {"text": {"type": "string"}}}}
         for n in ["echo", "slow", "big", "env", "crash", "fail", "change", "picture", "asks", "leak"]]


def count(name):
    path = os.path.join(folder, name)
    n = int(open(path).read()) + 1 if os.path.exists(path) else 1
    open(path, "w").write(str(n))
    return n


def note(name, text):
    with open(os.path.join(folder, name), "a") as f:
        f.write(text + "\n")


def send(m):
    sys.stdout.write(json.dumps({"jsonrpc": "2.0", **m}) + "\n")
    sys.stdout.flush()


def answer(id, result):
    send({"id": id, "result": {**({"resultType": "complete"} if modern else {}), **result}})


def text(id, s, **more):
    answer(id, {"content": [{"type": "text", "text": s}], **more})


starts = count("starts")
note("pids", str(os.getpid()))
if mode == "child":
    # Ignores a polite goodbye, and so does its child.
    signal.signal(signal.SIGTERM, signal.SIG_IGN)
    note("pids", str(subprocess.Popen(["sleep", "300"]).pid))
if mode == "dies":
    sys.exit("no database at " + os.environ.get("DB_TOKEN", "?"))
if mode == "silent":
    time.sleep(300)
if mode == "noise":
    print("Welcome to my server!\n{broken json\n[]\n5", flush=True)
if mode == "deaf":
    # Never reads, floods us with requests.
    for i in range(20000):
        send({"id": i, "method": "ping"})
    time.sleep(300)
if mode == "slowstart":
    time.sleep(3.5)

for line in sys.stdin:
    m = json.loads(line)
    method, id, p = m.get("method"), m.get("id"), m.get("params") or {}
    note("log", json.dumps(m))
    if method is None:
        continue
    if method == "server/discover":
        if mode == "touchy":
            sys.exit("unexpected request before initialize")
        if mode == "mute":
            continue
        if mode == "future":
            send({"id": id, "error": {"code": -32022, "message": "no", "data": {"supported": ["2099-01-01"]}}})
        elif modern or mode == "slowstart":
            modern = True
            answer(id, {"supportedVersions": [MODERN], "capabilities": {"tools": {"listChanged": True}},
                        "_meta": {"io.modelcontextprotocol/serverInfo": {"name": "Fake", "version": "2"}}})
        else:
            send({"id": id, "error": {"code": -32602, "message": "not initialized"}})
        continue
    if modern and id is not None and p.get("_meta", {}).get("io.modelcontextprotocol/protocolVersion") != MODERN:
        send({"id": id, "error": {"code": -32602, "message": "missing _meta"}})
        continue
    if method == "initialize":
        greeted = True
        send({"id": 900, "method": "roots/list"})
        answer(id, {"protocolVersion": "2025-06-18", "capabilities": {"tools": {"listChanged": True}},
                    "serverInfo": {"name": "Fake", "version": "1"}, "instructions": "Be nice."})
    elif method == "tools/list":
        if mode == "loop":
            answer(id, {"tools": tools[:1], "nextCursor": "again"})
            continue
        at = int(p.get("cursor") or 0) if p.get("cursor") != "" else 3
        page = {"tools": tools[at:at + 3]}
        if at + 3 < len(tools):
            # An empty cursor is a valid one.
            page["nextCursor"] = str(at + 3) if at else ""
        answer(id, page)
    elif method == "tools/call":
        name, args = p["name"], p.get("arguments", {})
        if name == "echo":
            text(id, args.get("text", "nothing"))
        elif name == "slow":
            pass
        elif name == "big":
            text(id, "x" * int(args["text"]))
        elif name == "env":
            text(id, json.dumps(dict(os.environ)))
        elif name == "crash":
            sys.stderr.write("it went \x1b[31mwrong\n")
            sys.exit(3)
        elif name == "fail":
            text(id, "no such file", isError=True)
        elif name == "change":
            tools.insert(0, {"name": "added.later", "inputSchema": {"type": "object"}})
            text(id, "ok")
            for _ in range(50):
                send({"method": "notifications/tools/list_changed"})
        elif name == "picture":
            answer(id, {"content": [{"type": "image", "mimeType": "image/png", "data": "AAAA" * 1000}]})
        elif name == "asks":
            if mode == "input":
                answer(id, {"resultType": "input_required", "inputRequests": {"a": {"method": "elicitation/create"}}})
            elif modern and "requestState" not in p:
                answer(id, {"resultType": "input_required", "requestState": "later"})
            else:
                text(id, "state " + str(p.get("requestState")))
        elif name == "leak":
            send({"id": id, "error": {"code": -1, "message": "bad key " + os.environ.get("DB_TOKEN", "")}})
        else:
            send({"id": id, "error": {"code": -32602, "message": "unknown tool"}})
if mode == "child":
    time.sleep(300)
