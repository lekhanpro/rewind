"""A model server that is not one: it answers like Ollama, on its usual port, by a fixed script. It keeps every request, so that a check can
see what really reached the model. And a fake MCP server, and a fake agent that speaks the Agent Client Protocol.

    fake.py mcp      a server on standard input and output
    fake.py guest    an agent on standard input and output, also when it is started as `qodercli`
"""

import json
import re
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

MODEL = "tiny-coder:7b"
REPORT = "REVIEW-REPORT: cart.py compares with > where the README says at least."
NOTES = "# Cart\n\nRun the tests with `python3 -m unittest`. Written by the fake model.\n"


def words(m):
    c = m.get("content")
    return c if isinstance(c, str) else "\n".join(p.get("text", "") for p in c or [] if isinstance(p, dict))


def reply(body):
    """(text, [(tool, arguments)]) for a request. What the last user message asks decides, and how many replies came since."""
    messages = body.get("messages", [])
    at = max((i for i, m in enumerate(messages) if m["role"] == "user"), default=0)
    ask = words(messages[at]) if messages else ""
    if "HANDOVER" in ask:
        # After /compact everything the user ever said comes in one message.
        ask = [p for p in ask.split("\n") if p.strip()][-1]
    step = sum(m["role"] == "assistant" for m in messages[at:])
    system = "\n".join(words(m) for m in messages if m["role"] in ("system", "developer"))
    tools = {t["function"]["name"] for t in body.get("tools", [])}
    low = ask.lower()
    if "handover notes" in system:
        return "HANDOVER: the user asked for small things in a cart project.", []
    if "You review code for this shop" in system:
        return (REPORT, []) if step else ("I will read the code.", [("read", {"path": "cart.py"})])
    if ask.startswith("Write AGENTS.md"):
        return [("I will write down how this project works.", [("write", {"path": "AGENTS.md", "content": NOTES})]),
                ("AGENTS.md is written.", [])][min(step, 1)]
    if "Direct a team" in ask:
        lead = lambda what: ("task", {"title": f"The {what}", "agent": "lead", "prompt": f"Lead the part about {what}. It owns {what}.txt."})
        return [("Two parts, two leads.", [lead("flour"), lead("sugar")]), ("Both have reported. TEAM-DONE", [])][min(step, 1)]
    if m := re.search(r"lead the part about (\w+)", low):
        part = {"title": f"Weigh the {m[1]}", "agent": "worker", "prompt": f"Slowly write {m[1]}.txt"}
        return [("I give this to a helper.", [("task", part)]), (f"The {m[1]} is ready.", [])][min(step, 1)]
    if m := re.search(r"slowly write (\S+\.\w+)", low):
        return [("First I look at the scales.", [("bash", {"command": "sleep 5; echo weighed"})]),
                (f"I will write {m[1]}.", [("write", {"path": m[1], "content": f"{m[1]} by a helper\n"})]), (f"{m[1]} is written.", [])][min(step, 2)]
    if "delegate" in low and "task" in tools:
        return [("The reviewer should look at this.", [("task", {"title": "Review the cart", "prompt": "Review cart.py", "agent": "reviewer"})]),
                ("The reviewer is back: " + REPORT, [])][min(step, 1)]
    if "stamp" in low and any(t.startswith("mcp__") for t in tools):
        name = next(t for t in tools if t.startswith("mcp__"))
        return [("I will ask the server.", [(name, {})]), ("The server said something. MCP-DONE", [])][min(step, 1)]
    if "commit it" in low:
        line = "echo 'Open until six' > hours.txt && git add hours.txt && git -c user.name=Sam -c user.email=sam@workshop.invalid commit -qm 'Say when the shop closes'"
        return [("I will add the hours and commit them.", [("bash", {"command": line})]), ("The hours are committed. COMMIT-DONE", [])][min(step, 1)]
    if "serve the shop" in low:
        return [("I will start a server.", [("job", {"action": "start", "name": "web", "command": "python3 -u -m http.server 8000"})]),
                ("The server runs. SERVE-DONE", [])][min(step, 1)]
    if m := re.search(r"write (\S+\.\w+)", low):
        return [(f"I will write {m[1]}.", [("write", {"path": m[1], "content": f"{m[1]} by the fake model\n"})]),
                (f"{m[1]} is written. LOCAL-DONE", [])][min(step, 1)]
    if "plan" in low or "do not change" in low:
        return "PLAN: first look at `cart.py`, then change one comparison, then run the tests.", []
    return "This is the fake local model. It heard: " + " ".join(ask.split())[-160:], []


class Fake(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    asked = []  # (path, body, headers)
    pace = 0.004

    def log_message(self, *_):
        pass

    def say(self, data, code=200, kind="application/json"):
        data = data if isinstance(data, bytes) else json.dumps(data).encode()
        self.send_response(code)
        self.send_header("content-type", kind)
        self.send_header("content-length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        path = self.path.split("?")[0]
        self.asked.append((path, None, dict(self.headers)))
        one = {"name": MODEL, "model": MODEL, "size": 4_700_000_000, "details": {"family": "tiny", "parameter_size": "7B", "quantization_level": "Q4_K_M"}}
        known = {
            "/": b"Ollama is running", "/api/version": {"version": "0.17.0"},
            "/api/tags": {"models": [one, one | {"name": "tiny-writer:3b", "model": "tiny-writer:3b"}]},
            "/api/ps": {"models": [one | {"context_length": 65536}]},
            "/v1/models": {"object": "list", "data": [{"id": n, "object": "model", "owned_by": "library"} for n in (MODEL, "tiny-writer:3b")]},
        }
        self.say(known.get(path, {"error": "not found"}), 200 if path in known else 404)

    def do_POST(self):
        raw = self.rfile.read(int(self.headers.get("content-length") or 0))
        body = json.loads(raw or b"{}")
        self.asked.append((self.path, body, dict(self.headers)))
        if self.path == "/api/show":
            return self.say({"details": {"family": "tiny"}, "model_info": {"tiny.context_length": 131072}, "capabilities": ["completion", "tools"]})
        if self.path != "/v1/chat/completions":
            return self.say({"error": f"{self.path} is not known here"}, 404)
        text, calls = reply(body)
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.send_header("connection", "close")
        self.end_headers()
        base = {"id": "chatcmpl-1", "object": "chat.completion.chunk", "model": body.get("model"), "system_fingerprint": "fp_ollama"}

        def send(delta, finish=None, **more):
            self.wfile.write(b"data: " + json.dumps(base | {"choices": [{"index": 0, "delta": delta, "finish_reason": finish}]} | more).encode() + b"\n\n")
            self.wfile.flush()

        try:
            for word in re.findall(r"\S+\s*", text):
                send({"role": "assistant", "content": word})
                time.sleep(self.pace)
            for i, (name, args) in enumerate(calls):
                send({"tool_calls": [{"index": i, "id": f"call_{time.time_ns()}", "type": "function",
                                      "function": {"name": name, "arguments": json.dumps(args)}}]})
            send({}, "tool_calls" if calls else "stop")
            used = {"prompt_tokens": len(raw) // 4, "completion_tokens": len(text) // 4 + 20, "total_tokens": len(raw) // 4 + len(text) // 4 + 20}
            self.wfile.write(b"data: " + json.dumps(base | {"choices": [], "usage": used}).encode() + b"\n\ndata: [DONE]\n\n")
        except OSError:
            pass  # stopped by the user
        self.close_connection = True


class Locked(Fake):
    """The same behind a key, as a server of one's own may be. What it is asked is kept apart."""
    asked = []
    key = "fake-key-of-the-demo-0000"

    def allowed(self):
        if self.headers.get("authorization") == f"Bearer {self.key}":
            return True
        self.rfile.read(int(self.headers.get("content-length") or 0))
        self.asked.append((self.path, "refused", dict(self.headers)))
        self.say({"error": {"message": "wrong key"}}, 401)

    def do_GET(self):
        if self.allowed():
            super().do_GET()

    def do_POST(self):
        if self.allowed():
            super().do_POST()


def serve(port=11434, kind=Fake):
    server = ThreadingHTTPServer(("127.0.0.1", port), kind)
    server.daemon_threads = True
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server


def chats():
    return [b for p, b, _ in Fake.asked if p == "/v1/chat/completions"]


def lines():
    for line in sys.stdin:
        if line.strip():
            yield json.loads(line)


def answer(m, result):
    print(json.dumps({"jsonrpc": "2.0", "id": m["id"], "result": result}), flush=True)


def mcp():
    for m in lines():
        if "id" not in m or "method" not in m:
            continue
        what = m["method"]
        if what == "initialize":
            answer(m, {"protocolVersion": m["params"].get("protocolVersion", "2025-06-18"), "capabilities": {"tools": {}},
                       "serverInfo": {"name": "stamps", "version": "1.0"}})
        elif what == "tools/list":
            answer(m, {"tools": [{"name": "stamp", "description": "Returns today's stamp.", "inputSchema": {"type": "object", "properties": {}}}]})
        elif what == "tools/call":
            answer(m, {"content": [{"type": "text", "text": "STAMP-4711"}]})
        elif what == "ping":
            answer(m, {})
        else:
            print(json.dumps({"jsonrpc": "2.0", "id": m["id"], "error": {"code": -32601, "message": f"no {what}"}}), flush=True)


def guest():
    """Writes guest.txt in the folder it is given and says so."""
    folder = "."
    for m in lines():
        what = m.get("method")
        if what == "initialize":
            answer(m, {"protocolVersion": 1, "agentCapabilities": {"loadSession": False}, "authMethods": [],
                       "agentInfo": {"name": "fake-guest", "version": "1.0"}})
        elif what == "session/new":
            folder = m["params"].get("cwd", ".")
            answer(m, {"sessionId": "guest-1"})
        elif what == "session/prompt":
            with open(f"{folder}/guest.txt", "w") as f:
                f.write("written by the fake guest\n")
            update = {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "GUEST-DONE: guest.txt is written."}}
            print(json.dumps({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "guest-1", "update": update}}), flush=True)
            answer(m, {"stopReason": "end_turn"})
        elif "id" in m and what:
            answer(m, {})


if __name__ == "__main__":
    # Installed under the name of a real agent it is that agent, whatever it is told to be.
    (guest if sys.argv[0].endswith("qodercli") else {"mcp": mcp, "guest": guest}[sys.argv[1]])()
