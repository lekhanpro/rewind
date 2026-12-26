"""A guest that behaves like `codex app-server`. Its messages have no "jsonrpc", like the real ones."""

import os
import queue
import sys
import uuid

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from play import *  # noqa: E402,F403

inbox = queue.Queue()


class Voice:
    cancelled = False
    spent = {}

    def __init__(self, thread, turn):
        self.thread, self.turn = thread, turn
        self.message, self.whole = None, ""
        self.next = 500

    def notify(self, method, **params):
        times = {"item/started": "startedAtMs", "item/completed": "completedAtMs"}
        if method in times:
            params[times[method]] = int(time.time() * 1000)
        say({"method": method, "params": {"threadId": self.thread, "turnId": self.turn, **params}})

    def hear(self, timeout=None):
        _, message = inbox.get(timeout=timeout)
        if message is None:
            os._exit(0)
        if message.get("method") == "turn/interrupt":
            assert message["params"] == {"threadId": self.thread, "turnId": self.turn}
            say({"id": message["id"], "result": {}})
            self.cancelled = True
        if message.get("method") == "turn/steer":
            assert message["params"]["expectedTurnId"] == self.turn
            say({"id": message["id"], "result": {"turnId": self.turn}})
            self.text(f"by the way: {message['params']['input'][0]['text']} ")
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

    def ask(self, *requests):
        ids = []
        for method, params in requests:
            self.next += 1
            ids.append(self.next)
            say({"id": self.next, "method": method, "params": {"threadId": self.thread, "turnId": self.turn, "startedAtMs": 1, **params}})
        answers = {}
        while len(answers) < len(ids):
            message = self.hear()
            if message.get("id") in ids and "method" not in message:
                answers[message["id"]] = message["result"]
        if self.cancelled:
            raise Cancelled
        return [answers[i] for i in ids]

    def text(self, text):
        if self.message is None:
            self.message = f"item_{uuid.uuid4().hex[:8]}"
            self.notify("item/started", item={"type": "agentMessage", "id": self.message, "text": ""})
        self.whole += text
        self.notify("item/agentMessage/delta", itemId=self.message, delta=text)

    def close(self):
        if self.message:
            self.notify("item/completed", item={"type": "agentMessage", "id": self.message, "text": self.whole})
        self.message, self.whole = None, ""

    def think(self, text):
        self.notify("item/reasoning/summaryTextDelta", itemId="r", delta=text, summaryIndex=0)

    def begin_tool(self, call, name, args):
        self.close()
        if name == "edit":
            item = {"type": "fileChange", "id": call, "status": "inProgress",
                    "changes": [{"path": os.path.abspath(args["path"]), "kind": {"type": "add"}, "diff": "+" + args["text"]}]}
        else:
            item = {"type": "commandExecution", "id": call, "command": args["command"], "cwd": os.getcwd(), "commandActions": [], "status": "inProgress"}
        self.notify("item/started", item=item)
        return item

    def tool(self, call, name, args, do, asks=0):
        item = self.begin_tool(call, name, args)
        if name == "edit":
            request = ("item/fileChange/requestApproval", {"itemId": call, "reason": "to change it"})
        else:
            request = ("item/commandExecution/requestApproval", {"itemId": call, "command": args["command"]})
        answers = self.ask(*[request] * asks) if asks else []
        if any(a["decision"] not in ("accept", "acceptForSession") for a in answers):
            self.notify("item/completed", item={**item, "status": "declined"})
            return
        ok, output = do()
        if name != "edit":
            self.notify("item/commandExecution/outputDelta", itemId=call, delta=output)
        end = {"aggregatedOutput": output, "exitCode": 0 if ok else 1}
        self.notify("item/completed", item={**item, "status": "completed" if ok else "failed", **(end if name != "edit" else {})})

    def question(self, call, question, options):
        self.close()
        questions = [{"id": "q", "header": "Q", "question": question, "isOther": True, "isSecret": False,
                      "options": [{"label": o, "description": ""} for o in options]}]
        return self.ask(("item/tool/requestUserInput", {"itemId": call, "isBlocking": True, "questions": questions}))[0]

    def plan(self, items):
        plan = [{"step": i, "status": "pending"} for i in items]
        plan[0]["status"] = "inProgress"
        self.notify("turn/plan/updated", explanation=None, plan=plan)

    def usage(self):
        total = self.spent.setdefault(self.thread, {"inputTokens": 1000, "cachedInputTokens": 900, "outputTokens": 50, "reasoningOutputTokens": 0, "totalTokens": 1050})
        last = {"inputTokens": 100, "cachedInputTokens": 90, "outputTokens": 5, "reasoningOutputTokens": 0, "totalTokens": 105}
        for key in last:
            total[key] += last[key]
        for _ in range(2):
            self.notify("thread/tokenUsage/updated", tokenUsage={"total": total, "last": last, "modelContextWindow": 200000})

    def stray(self):
        self.notify("something/new", x=1)
        say({"method": "item/agentMessage/delta", "params": {"threadId": "another", "turnId": "t", "itemId": "z", "delta": "NOT MINE"}})
        say({"method": "turn/completed", "params": {"threadId": "another", "turn": {"id": "t", "status": "failed", "items": []}}})
        say({"id": 77, "method": "attestation/generate", "params": {}})
        while True:
            message = self.hear()
            if message.get("id") == 77:
                self.text(f"refused with {message['error']['code']} ")
                return

    def end(self, status, error=None):
        self.close()
        self.notify("turn/completed", turn={"id": self.turn, "status": status, "items": [], "error": error})

    def finish(self):
        self.end("completed")

    def fail(self, why):
        info = "unauthorized" if why == "auth" else "badRequest"
        self.end("failed", {"message": why, "codexErrorInfo": info})


def main():
    assert sys.argv[1:] == ["app-server"], sys.argv
    misbehave_at_start()
    Pipe("in", sys.stdin, inbox)
    ready, threads = False, {}
    while True:
        _, message = inbox.get()
        if message is None:
            return
        method, params = message.get("method"), message.get("params") or {}
        if method == "initialized":
            ready = True
        if "id" not in message or method is None:
            continue

        def answer(result=None, error=None):
            say({"id": message["id"], **({"error": error} if error else {"result": result})})

        if method == "initialize":
            assert params["clientInfo"]["name"] == "rewind"
            answer({"userAgent": "fake"})
        elif not ready:
            answer(error={"code": -32600, "message": "Not initialized"})
        elif method == "account/read":
            account = None if "signin" in FAKE else {"type": "chatgpt", "email": "somebody@example.com", "planType": "pro"}
            answer({"account": account, "requiresOpenaiAuth": True})
        elif method == "thread/start":
            thread = f"thr_{uuid.uuid4().hex[:8]}"
            threads[thread] = []
            answer({"thread": {"id": thread}})
        elif method in ("thread/resume", "thread/fork"):
            old = recall(params["threadId"])
            assert params["excludeTurns"] is True
            if old is None:
                answer(error={"code": -32600, "message": "no rollout found"})
                continue
            thread = params["threadId"]
            if method == "thread/fork":
                thread = f"thr_{uuid.uuid4().hex[:8]}"
                until = params.get("lastTurnId")
                if until:
                    old = old[:[t for t, _ in old].index(until) + 1]
            threads[thread] = old
            answer({"thread": {"id": thread}})
        elif method == "turn/start":
            assert params["sandboxPolicy"]["type"] == "externalSandbox" and params["approvalPolicy"] == "on-request"
            thread, turn = params["threadId"], f"turn_{uuid.uuid4().hex[:8]}"
            answer({"turn": {"id": turn, "status": "inProgress", "items": [], "error": None}})
            voice = Voice(thread, turn)
            voice.notify("turn/started", turn={"id": turn, "status": "inProgress", "items": [], "error": None})
            text = params["input"][0]["text"]
            threads[thread].append([turn, text])
            remember(thread, threads[thread])
            if len(params["input"]) > 1:
                voice.text(f"I see {[i['url'].split(';')[0][5:] for i in params['input'][1:]]} ")
            if "model" in text:
                voice.text(f"I am {params.get('model')} ")
            try:
                play(voice, [p for _, p in threads[thread]])
            except Cancelled:
                voice.end("interrupted")
        else:
            answer(error={"code": -32601, "message": "Method not found"})


main()
