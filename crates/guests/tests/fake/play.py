"""What the three fake guests share. The prompt is a little play: each line is one thing to do, good or bad.

The program that uses it gives a `voice` that says everything in its own protocol.
"""

import json
import os
import queue
import signal
import subprocess
import sys
import threading
import time

FAKE = set(os.environ.get("FAKE", "").split(","))
STATE = os.environ.get("FAKE_STATE", "/tmp/fake-state")


class Cancelled(Exception):
    pass


def log(way, message):
    """Everything said, so that it can be held against the schemas of the real programs. See `tests/check.py`."""
    os.makedirs(STATE, exist_ok=True)
    with open(f"{STATE}/{os.path.basename(sys.argv[0])}.log", "a") as f:
        f.write(json.dumps([way, message]) + "\n")


class Pipe:
    """Lines of JSON from a program, each put into `inbox` with a name."""

    def __init__(self, name, source, inbox):
        def read():
            for line in source:
                if line.strip():
                    message = json.loads(line)
                    log(name, message)
                    inbox.put((name, message))
            inbox.put((name, None))

        threading.Thread(target=read, daemon=True).start()


def write(out, message):
    out.write(json.dumps(message) + "\n")
    out.flush()


def say(message):
    log("out", message)
    write(sys.stdout, message)


def misbehave_at_start():
    if "dead" in FAKE:
        print("cannot find my own files", file=sys.stderr, flush=True)
        sys.exit(3)
    if "silent" in FAKE:
        print("loading for ever", file=sys.stderr, flush=True)
        time.sleep(1000)
    if "garbage" in FAKE:
        while True:
            print("Welcome! \x1b[31mPress any key\x1b[0m {", flush=True)
            time.sleep(0.05)


def remember(session, prompts):
    os.makedirs(STATE, exist_ok=True)
    with open(f"{STATE}/{session}.json", "w") as f:
        json.dump(prompts, f)


def recall(session):
    try:
        with open(f"{STATE}/{session}.json") as f:
            return json.load(f)
    except FileNotFoundError:
        return None


def last_part(text):
    """Without what Rewind puts in front when it tells a conversation."""
    return text.split("Now the user says:\n\n")[-1]


def shell(command):
    done = subprocess.run(["sh", "-c", command], capture_output=True, text=True, stdin=subprocess.DEVNULL)
    return done.returncode == 0, done.stdout + done.stderr


def put(path, text):
    folder = os.path.dirname(path)
    if folder:
        os.makedirs(folder, exist_ok=True)
    with open(path, "w") as f:
        f.write(text + "\n")
    return True, "written"


def play(voice, prompts):
    """Acts out the last prompt. `prompts` are all of the conversation."""
    text = last_part(prompts[-1])
    count = 0
    busy = False
    for line in text.splitlines():
        word, _, rest = line.strip().partition(" ")
        if busy and "fast" not in FAKE:
            # The model reads the result before it does the next thing.
            time.sleep(0.3)
        busy = word in ("write", "askwrite", "run", "ask", "asktwice")
        count += 1
        call = f"call-{len(prompts)}-{count}"
        if word == "say":
            for part in rest.split(" "):
                voice.text(part + " ")
        elif word == "think":
            voice.think(rest)
        elif word in ("write", "askwrite"):
            path, _, content = rest.partition(" ")
            voice.tool(call, "edit", {"path": path, "text": content}, lambda: put(path, content), asks=int(word != "write"))
        elif word in ("run", "ask", "asktwice"):
            asks = {"run": 0, "ask": 1, "asktwice": 2}[word]
            voice.tool(call, "bash", {"command": rest}, lambda: shell(rest), asks=asks)
        elif word == "question":
            question, *options = rest.split("|")
            voice.text("answer: " + json.dumps(voice.question(call, question, options)) + " ")
        elif word == "plan":
            voice.plan(rest.split(","))
        elif word == "usage":
            voice.usage()
        elif word == "stray":
            voice.stray()
        elif word == "garbage":
            print("npm WARN something " + "x" * 200 + "\n[1, 2\n\n17\n\"text\"", flush=True)
        elif word == "huge":
            print(json.dumps({"method": "x", "params": "x" * (40 << 20)}), flush=True)
        elif word == "sleep":
            time.sleep(float(rest))
        elif word == "wait":
            voice.until_cancelled()
        elif word == "hang":
            signal.signal(signal.SIGTERM, signal.SIG_IGN)
            time.sleep(1000)
        elif word == "die":
            print("segmentation fault, sorry", file=sys.stderr, flush=True)
            os._exit(int(rest or 1))
        elif word == "halfway":
            # The end comes while a tool runs and after it changed something.
            voice.begin_tool(call, "bash", {"command": "make"})
            put("halfway.txt", "half")
            os._exit(9)
        elif word == "child":
            subprocess.Popen(["sh", "-c", rest], start_new_session=True, stdin=subprocess.DEVNULL,
                             stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        elif word == "listen":
            voice.listen(float(rest))
        elif word == "memory":
            voice.text(f"I remember {json.dumps([last_part(p) for p in prompts[:-1]])} ")
        elif word == "told":
            voice.text("I was told " + json.dumps(prompts[-1].split("Now the user says:")[0]) + " ")
        elif word == "args":
            voice.text(json.dumps(sys.argv[1:]) + " ")
        elif word == "fail":
            return voice.fail(rest)
        elif word:
            voice.text(f"[{word}?] ")
    voice.finish()
