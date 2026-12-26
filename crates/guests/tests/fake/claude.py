"""A guest that behaves like `claude -p` with JSON lines, permission prompts through an MCP server included."""

import argparse
import os
import queue
import subprocess
import sys
import uuid

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from play import *  # noqa: E402,F403

inbox = queue.Queue()


class Desk:
    """The MCP server of the command line, over pipes, as any other."""

    def __init__(self, config):
        server = json.loads(config)["mcpServers"]["rewind"]
        self.process = subprocess.Popen([server["command"], *server["args"]], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        Pipe("desk", self.process.stdout, inbox)
        self.next = 0
        self.send("initialize", {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "fake", "version": "1"}})
        self.wait(self.next)
        write(self.process.stdin, {"jsonrpc": "2.0", "method": "notifications/initialized"})
        self.send("tools/list", {})
        tools = self.wait(self.next)["result"]["tools"]
        assert [t["name"] for t in tools] == ["ask"]

    def send(self, method, params):
        self.next += 1
        write(self.process.stdin, {"jsonrpc": "2.0", "id": self.next, "method": method, "params": params})
        return self.next

    def wait(self, *_):
        while True:
            name, message = inbox.get()
            if name == "desk":
                return message
            inbox.put((name, message))
            time.sleep(0.01)


class Voice:
    cancelled = False
    used = False

    def __init__(self, session, desk, asked):
        self.session, self.desk, self.asked = session, desk, asked
        self.message = None
        self.streamed = ""

    def out(self, **message):
        say({"session_id": self.session, "uuid": str(uuid.uuid4()), "parent_tool_use_id": None, **message})

    def event(self, **event):
        self.out(type="stream_event", event=event)

    def open(self):
        if self.message is None:
            self.message = f"msg_{uuid.uuid4().hex[:8]}"
            usage = {"input_tokens": 3, "cache_read_input_tokens": 50, "cache_creation_input_tokens": 7, "output_tokens": 1}
            self.event(type="message_start", message={"id": self.message, "usage": usage})
            self.event(type="content_block_start", index=0, content_block={"type": "text", "text": ""})

    def close(self, block=None):
        """The whole message once more, as it comes after its pieces."""
        if self.message is None:
            return
        content = [{"type": "text", "text": self.streamed}] if self.streamed else []
        usage = {"input_tokens": 3, "cache_read_input_tokens": 50, "cache_creation_input_tokens": 7, "output_tokens": 1}
        for part in content + ([block] if block else []):
            self.out(type="assistant", message={"id": self.message, "role": "assistant", "content": [part], "usage": usage})
        self.event(type="message_delta", delta={}, usage={"output_tokens": 20})
        self.event(type="message_stop")
        self.message, self.streamed = None, ""

    def hear(self, timeout=None):
        name, message = inbox.get(timeout=timeout)
        if name == "in" and message is None:
            os._exit(0)
        if name == "in" and message.get("type") == "control_request":
            assert message["request"] == {"subtype": "interrupt"}
            say({"type": "control_response", "response": {"subtype": "success", "request_id": message["request_id"]}})
            self.cancelled = True
        if name == "in" and message.get("type") == "user":
            self.asked.append(message["uuid"])
            self.text(f"by the way: {message['message']['content'][0]['text']} ")
        return name, message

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
        self.open()
        self.streamed += text
        self.event(type="content_block_delta", index=0, delta={"type": "text_delta", "text": text})

    def think(self, text):
        self.open()
        self.event(type="content_block_delta", index=0, delta={"type": "thinking_delta", "thinking": text})

    def permission(self, call, name, args, times=1):
        ids = [self.desk.send("tools/call", {"name": "ask", "arguments": {"tool_name": name, "input": args, "tool_use_id": call}})
               for _ in range(times)]
        answers = {}
        while len(answers) < times:
            source, message = self.hear()
            if self.cancelled:
                raise Cancelled
            if source == "desk" and message.get("id") in ids:
                [block] = message["result"]["content"]
                assert block["type"] == "text"
                answers[message["id"]] = json.loads(block["text"])
        return list(answers.values())

    def begin_tool(self, call, name, args):
        self.open()
        name, args = self.real(name, args)
        self.close({"type": "tool_use", "id": call, "name": name, "input": args})
        return name, args

    def real(self, name, args):
        if name == "edit":
            return "Write", {"file_path": os.path.abspath(args["path"]), "content": args["text"]}
        return "Bash", {"command": args["command"], "description": "x"}

    def tool(self, call, name, args, do, asks=0):
        name, args = self.begin_tool(call, name, args)
        answers = self.permission(call, name, args, asks) if asks else []
        denied = [a["message"] for a in answers if a["behavior"] != "allow"]
        ok, output = (False, denied[0]) if denied else do()
        block = {"type": "tool_result", "tool_use_id": call, "content": output, "is_error": not ok}
        self.out(type="user", message={"role": "user", "content": [block]})

    def question(self, call, question, options):
        args = {"questions": [{"question": question, "header": "Q", "multiSelect": False,
                               "options": [{"label": o, "description": ""} for o in options]}]}
        self.open()
        self.close({"type": "tool_use", "id": call, "name": "AskUserQuestion", "input": args})
        [answer] = self.permission(call, "AskUserQuestion", args)
        block = {"type": "tool_result", "tool_use_id": call, "content": "ok"}
        self.out(type="user", message={"role": "user", "content": [block]})
        return answer

    def plan(self, items):
        todos = [{"content": i, "status": "pending", "activeForm": i} for i in items]
        todos[0]["status"] = "in_progress"
        self.open()
        self.close({"type": "tool_use", "id": "todo", "name": "TodoWrite", "input": {"todos": todos}})
        self.out(type="user", message={"role": "user", "content": [{"type": "tool_result", "tool_use_id": "todo", "content": [{"type": "text", "text": "ok"}]}]})

    def usage(self):
        self.used = True

    def stray(self):
        self.out(type="something_new", x=1)
        self.out(type="system", subtype="api_retry", attempt=1, max_retries=3, retry_delay_ms=1500, error="overloaded", error_status=529)
        self.out(type="assistant", parent_tool_use_id="nobody", message={"id": "other", "content": [{"type": "text", "text": "NOT MINE"}]})
        # Something in the background had a turn of its own.
        self.out(type="result", subtype="success", is_error=False, result="NOT MINE", user_message_uuid=str(uuid.uuid4()))
        self.text("refused with -32601 ")

    def result(self, **more):
        self.close()
        cost = 0.25 if self.used else 0
        self.out(**{"type": "result", "subtype": "success", "is_error": False, "result": "", "total_cost_usd": cost, "usage": {},
                    "modelUsage": {"fake-1": {"contextWindow": 200000}}, "user_message_uuids": self.asked, "stop_reason": "end_turn", **more})

    def finish(self):
        self.result()

    def fail(self, why):
        self.close()
        if why == "auth":
            text = "Not logged in · Please run /login"
            self.out(type="assistant", error="authentication_failed", message={"id": "e", "content": [{"type": "text", "text": text}]})
            return self.result(is_error=True, result=text)
        self.result(is_error=True, result=f"API Error: {why}")


def main():
    misbehave_at_start()
    flags = argparse.ArgumentParser()
    for flag in ("-p", "--verbose", "--include-partial-messages", "--fork-session"):
        flags.add_argument(flag, action="store_true")
    for flag in ("--input-format", "--output-format", "--permission-prompt-tool", "--mcp-config", "--resume", "--model", "--effort"):
        flags.add_argument(flag)
    args = flags.parse_args()
    assert args.p and args.verbose and args.input_format == args.output_format == "stream-json"
    assert args.permission_prompt_tool == "mcp__rewind__ask"
    session, prompts = str(uuid.uuid4()), []
    if args.resume:
        prompts = recall(args.resume)
        if prompts is None:
            print(f"No conversation found with session ID: {args.resume}", file=sys.stderr)
            sys.exit(1)
        if not args.fork_session:
            session = args.resume
    Pipe("in", sys.stdin, inbox)
    desk = Desk(args.mcp_config)
    while True:
        name, message = inbox.get()
        if name == "in" and message is None:
            return
        if name != "in" or message["type"] != "user":
            continue
        say({"type": "system", "subtype": "init", "session_id": session, "model": args.model or "fake-1",
             "mcp_servers": [{"name": "rewind", "status": "connected"}], "apiKeySource": "none"})
        voice = Voice(session, desk, [message["uuid"]])
        content = message["message"]["content"]
        prompts.append(content[-1]["text"])
        if "signin" in FAKE:
            voice.fail("auth")
            continue
        remember(session, prompts)
        if len(content) > 1:
            voice.text(f"I see {[b['source']['media_type'] for b in content[:-1]]} ")
        if "model" in content[-1]["text"]:
            voice.text(f"I am {args.model} ")
        try:
            play(voice, prompts)
        except Cancelled:
            voice.close()
            voice.out(type="result", subtype="error_during_execution", is_error=True, errors=["interrupted"], total_cost_usd=0)


main()
