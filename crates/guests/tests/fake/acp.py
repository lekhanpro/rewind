"""A guest that speaks the Agent Client Protocol."""

import os
import queue
import sys
import uuid

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from play import *  # noqa: E402,F403

inbox = queue.Queue()


class Voice:
    def __init__(self, session, prompt):
        self.session, self.prompt = session, prompt
        self.next = 100
        self.notes = []

    def update(self, what, /, **more):
        update = {"sessionUpdate": what, **more}
        say({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": self.session, "update": update}})

    def ask(self, *requests):
        """Sends all at once and waits for all answers."""
        ids = []
        for method, params in requests:
            self.next += 1
            # Names of requests may be text, too.
            ids.append(f"q-{self.next}")
            say({"jsonrpc": "2.0", "id": ids[-1], "method": method, "params": {"sessionId": self.session, **params}})
        answers = {}
        while len(answers) < len(ids):
            message = self.hear()
            if message.get("id") in ids:
                answers[message["id"]] = message.get("result", message.get("error"))
        if self.cancelled:
            raise Cancelled
        return [answers[i] for i in ids]

    cancelled = False

    def hear(self, timeout=None):
        _, message = inbox.get(timeout=timeout)
        if message is None:
            os._exit(0)
        if message.get("method") == "session/cancel":
            self.cancelled = True
        return message

    def until_cancelled(self):
        while not self.cancelled:
            self.hear()
        raise Cancelled

    def listen(self, seconds):
        try:
            while True:
                self.hear(seconds)
        except queue.Empty:
            pass

    def text(self, text):
        self.update("agent_message_chunk", content={"type": "text", "text": text})

    def think(self, text):
        self.update("agent_thought_chunk", content={"type": "text", "text": text})

    def begin_tool(self, call, name, args):
        # First only that there is something, then what.
        self.update("tool_call", toolCallId=call, title=name, kind={"bash": "execute", "edit": "edit"}[name], status="pending")
        more = {"rawInput": args}
        if name == "edit":
            path = os.path.abspath(args["path"])
            more = {"locations": [{"path": path}],
                    "content": [{"type": "diff", "path": path, "oldText": None, "newText": args["text"]}]}
        self.update("tool_call_update", toolCallId=call, status=None, **more)

    def tool(self, call, name, args, do, asks=0):
        self.begin_tool(call, name, args)
        options = [{"optionId": "y", "name": "Allow", "kind": "allow_once"},
                   {"optionId": "a", "name": "Always allow this", "kind": "allow_always"},
                   {"optionId": "n", "name": "Reject", "kind": "reject_once"}]
        request = ("session/request_permission", {"toolCall": {"toolCallId": call}, "options": options})
        answers = self.ask(*[request] * asks) if asks else []
        if any(a["outcome"].get("optionId") not in ("y", "a") for a in answers):
            self.update("tool_call_update", toolCallId=call, status="failed", rawOutput="rejected")
            return
        self.update("tool_call_update", toolCallId=call, status="in_progress")
        ok, output = do()
        block = {"type": "content", "content": {"type": "text", "text": output}}
        end = {"toolCallId": call, "status": "completed" if ok else "failed", "content": [block]}
        self.update("tool_call_update", **end)
        # Some say it twice.
        self.update("tool_call_update", **end)

    def question(self, call, question, options):
        schema = {"type": "object", "properties": {"q": {"type": "string", "oneOf": [{"const": o.lower(), "title": o} for o in options]},
                                                   "q_custom": {"type": "string"}}, "required": ["q"]}
        return self.ask(("elicitation/create", {"mode": "form", "message": question, "requestedSchema": schema}))[0]

    def plan(self, items):
        entries = [{"content": i, "priority": "low", "status": "pending"} for i in items]
        entries[0]["status"] = "in_progress"
        self.update("plan", entries=entries)

    def usage(self):
        self.update("usage_update", used=1234, size=200000, cost={"amount": 0.25, "currency": "USD"})
        self.used = {"inputTokens": 10, "outputTokens": 5, "cachedReadTokens": 90, "totalTokens": 105}

    used = None

    def stray(self):
        self.update("something_new", x=1)
        say({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "another", "update": {
            "sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "NOT MINE"}}}})
        say({"jsonrpc": "2.0", "method": "_vendor/ping"})
        say({"jsonrpc": "2.0", "id": 999, "result": "nobody asked"})
        say({"jsonrpc": "2.0", "id": 77, "method": "fs/read_text_file", "params": {"sessionId": self.session, "path": "/etc/passwd"}})
        while True:
            message = self.hear()
            if message.get("id") == 77:
                self.text(f"refused with {message['error']['code']} ")
                return

    def end(self, **more):
        say({"jsonrpc": "2.0", "id": self.prompt, **more})

    def finish(self):
        self.end(result={"stopReason": "end_turn", "usage": self.used})

    def fail(self, why):
        if why == "auth":
            return self.end(error={"code": -32000, "message": "Authentication required"})
        self.end(error={"code": -32603, "message": "Internal error", "data": {"details": why}})


def main():
    misbehave_at_start()
    Pipe("in", sys.stdin, inbox)
    sessions = {}
    model = "small"

    def options():
        values = [{"group": "g", "name": "G", "options": [{"value": "small", "name": "Small"}, {"value": "big", "name": "The Big One"}]}]
        return [{"id": "m", "name": "Model", "category": "model", "type": "select", "currentValue": model, "options": values}]

    while True:
        _, message = inbox.get()
        if message is None:
            return
        method, params = message.get("method"), message.get("params") or {}
        if "id" not in message or method is None:
            continue

        def answer(result=None, error=None):
            body = {"error": error} if error else {"result": result}
            say({"jsonrpc": "2.0", "id": message["id"], **body})

        if method == "initialize":
            session = {} if "noresume" in FAKE else {"resume": {}}
            if "fork" in FAKE:
                session["fork"] = {}
            answer({"protocolVersion": 2 if "new" in FAKE else 1,
                    "agentCapabilities": {"loadSession": "load" in FAKE, "sessionCapabilities": session,
                                          "promptCapabilities": {"image": True}}, "authMethods": []})
        elif method == "session/new":
            if "signin" in FAKE:
                answer(error={"code": -32000, "message": "Authentication required"})
                continue
            session = str(uuid.uuid4())
            sessions[session] = []
            answer({"sessionId": session, "configOptions": options()})
        elif method in ("session/resume", "session/load", "session/fork"):
            old = recall(params["sessionId"])
            if old is None:
                answer(error={"code": -32002, "message": "Resource not found"})
                continue
            session = params["sessionId"]
            if method == "session/load":
                Voice(session, 0).text("THE PAST")
            if method == "session/fork":
                session = str(uuid.uuid4())
            sessions[session] = old
            answer({"sessionId": session, "configOptions": options()})
        elif method == "session/set_config_option":
            model = params["value"]
            answer({"configOptions": options()})
        elif method == "session/prompt":
            session = params["sessionId"]
            voice = Voice(session, message["id"])
            blocks = params["prompt"]
            sessions[session].append(blocks[0]["text"])
            remember(session, sessions[session])
            if len(blocks) > 1:
                voice.text(f"I see {[b['mimeType'] for b in blocks[1:]]} ")
            if "model" in blocks[0]["text"]:
                voice.text(f"I am {model} ")
            try:
                play(voice, sessions[session])
            except Cancelled:
                voice.end(result={"stopReason": "cancelled"})
        else:
            answer(error={"code": -32601, "message": "Method not found"})


main()
