"""A stand-in for a model: an OpenAI-compatible server on this machine that asks for a fixed list of tool calls. It lets the
real agent program run, with its real tools, without a key and with the same result every time."""

import json
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import snapshot

SNAP = {"tool": "snapshot"}


class FakeModel:
    """`steps` are actions from scenarios.py, or SNAP to have the agent's own shell describe the folder. `call` turns an
    action into (tool name, arguments) for the agent at hand."""

    def __init__(self, steps, call):
        self.steps, self.call = list(steps), call
        self.snapshots = []  # one per SNAP
        self.failures = []  # tool results that do not look right
        self.at, self.parts, self.sent, self.made = 0, [], None, 0
        self.last_call = {}  # position in steps -> id of its last call
        self.requests = 0
        fake = self

        class Handler(BaseHTTPRequestHandler):
            def do_POST(self):
                body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                reply = fake.answer(body)
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.end_headers()
                usage = {"prompt_tokens": 100, "completion_tokens": 10, "total_tokens": 110}
                finish = "tool_calls" if "tool_calls" in reply else "stop"
                for chunk in ({"choices": [{"index": 0, "delta": reply, "finish_reason": None}]},
                              {"choices": [{"index": 0, "delta": {}, "finish_reason": finish}], "usage": usage}):
                    self.wfile.write(b"data: " + json.dumps({"id": "x", "object": "chat.completion.chunk", **chunk}).encode() + b"\n\n")
                self.wfile.write(b"data: [DONE]\n\n")

            def log_message(self, *_):
                pass

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.url = f"http://127.0.0.1:{self.server.server_port}/v1"

    def __enter__(self):
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        return self

    def __exit__(self, *_):
        self.server.shutdown()
        self.server.server_close()

    def answer(self, body):
        self.requests += 1
        result = next((m for m in reversed(body["messages"]) if m["role"] == "tool" and m["tool_call_id"] == self.sent), None)
        if self.sent and result is None:
            self.failures.append("a tool result never came back")
        elif self.sent:
            self.take(str(result["content"]))
        if self.at >= len(self.steps):
            self.sent = None
            return {"role": "assistant", "content": "Done."}
        step = self.steps[self.at]
        action = {"tool": "bash", "command": snapshot.command(len(self.parts))} if step is SNAP else step
        name, args = self.call(action)
        self.made += 1
        self.sent = f"call_{self.made}"
        self.last_call[self.at] = self.sent
        function = {"name": name, "arguments": json.dumps(args)}
        return {"role": "assistant", "content": None, "tool_calls": [{"index": 0, "id": self.sent, "type": "function", "function": function}]}

    def take(self, output):
        if self.steps[self.at] is SNAP:
            part = snapshot.decode_part(output)
            if not part or part[0] != len(self.parts):
                self.failures.append(f"no snapshot in: {output[:300]}")
                self.at = len(self.steps)
                return
            self.parts.append(part[2])
            if len(self.parts) < part[1]:
                return
            self.snapshots.append(snapshot.decode(self.parts))
            self.parts = []
        self.at += 1
