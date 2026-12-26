"""What is planned in docs/design/hub.md. Each place looks whether the feature is there. If not, the check is skipped and says so; if it is, it
is tried as far as this script knows the way, and what it does not find there counts as failed, with a picture."""

import json
import re
import subprocess
from pathlib import Path

import fake
from commands import listed
from project import HOME, changed, config, hashes
from report import Skip
from term import *


def app(*args, cwd="/home/sam", stdin="", timeout=60):
    r = subprocess.run([BIN, *args], cwd=cwd, env=environment("/home/sam"), input=stdin, capture_output=True, text=True, timeout=timeout)
    return r.returncode, r.stdout + r.stderr


def subcommands():
    out = app("--help")[1].split("Commands:")[1].split("\n\n")[0]
    return re.findall(r"^  ([a-z][\w-]*)", out, re.M)


def run(report, shop):
    config(f'model = "ollama/{fake.MODEL}"\nhome = "koi"\n')
    begin = hashes(shop)
    said = subcommands()
    with report.check("hub", "a local model, through a fake Ollama") as c:
        with Term([], shop) as s:
            c.term = s
            c.shows(s, HOME_WORDS)
            c.need(s.find(re.escape(fake.MODEL)), "the home screen names the model")
            s.run(1.5)
            c.see(s, "home")
            n = len(fake.chats())
            s.send("write greeting.txt")
            c.shows(s, r"LOCAL-DONE", timeout=30)
            s.run(0.6)
            c.see(s, "done")
            sent = fake.chats()[n:]
            c.need(len(sent) == 2, "it asked twice: once for the work, once with the result of the tool", len(sent))
            c.need(all(b["model"] == fake.MODEL for b in sent), "it named the right model")
            c.need(any("tools" in b for b in sent), "it offered its tools")
            c.need(changed(begin, hashes(shop)) == [], "the real folder is untouched", changed(begin, hashes(shop)) or "it is unchanged")
            c.need(any(p == "/api/show" for p, _, _ in fake.Fake.asked), "it asked Ollama how much context there is")
            names = listed(s) if s.clear() is None else []
            s.leave()
    with report.check("hub", "a local model without the interface") as c:
        code, out = app("run", "write script.txt", "--apply", cwd=shop)
        c.need(code == 0, "rewind run ends with code 0", code)
        f = shop / "script.txt"
        c.must(f.exists(), "--apply brought the file into the folder", out.strip().split("\n")[-1])
        c.need(f.read_text() == "script.txt by the fake model\n", "with the right content")
        f.unlink()

    def lacks(what):
        raise Skip(f"Not in this build: {what}.")

    with report.check("hub", "/connect with a fake server") as c:
        if "connect" not in names:
            lacks("/connect is not in the list of commands")
        fake.serve(8123, fake.Locked)
        with Term([], shop) as s:
            c.term = s
            c.shows(s, HOME_WORDS)
            s.run(1)
            s.type("/connect", enter=True)
            s.run(2)
            c.see(s, "models")
            c.need(s.find(re.escape(fake.MODEL)) or s.find("Ollama +running here"), "it found the local server by itself")
            s.keys("tab", pause=0.8)
            c.see(s, "other half")
            if not s.find("Not connected"):
                s.keys("tab", pause=0.8)
            c.shows(s, r"Not connected", "it lists what could be connected")
            shown = s.term.text()
            for _ in range(6):
                s.keys("pagedown", pause=0.15)
                shown += s.term.text()
            for who in ("Anthropic", "OpenAI|ChatGPT", "OpenRouter", "Gemini", "Ollama"):
                c.need(re.search(who, shown), f"it offers {who.replace('|', ' or ')}")
            s.type("own address")
            s.run(0.5)
            c.see(s, "own server")
            s.key("enter")
            s.run(0.8)
            if s.find("Enter an address"):
                s.key("enter")
            c.shows(s, r"Its address")
            s.type("http://localhost:8123/v1", enter=True)
            c.shows(s, r"Its key")
            s.type(fake.Locked.key)
            s.run(0.4)
            c.see(s, "key typed")
            c.need(fake.Locked.key not in s.term.text().replace("\n", ""), "the key does not show while it is typed")
            s.key("enter")
            s.run(3)
            c.see(s, "connected")
            c.need(any(b != "refused" for _, b, _ in fake.Locked.asked), "the server was asked, with the right key", f"{len(fake.Locked.asked)} requests")
            c.need(fake.Locked.key not in s.term.text().replace("\n", ""), "and it does not show afterwards")
            kept = [p for d in (".config", ".local/share") for p in (HOME / d).rglob("*") if p.is_file() and fake.Locked.key.encode() in p.read_bytes()]
            c.need(kept, "it is kept in a file, since there is no key store here", [p.name for p in kept] or "in no file")
            c.need(all(p.stat().st_mode & 0o77 == 0 for p in kept), "that only the user can read", [oct(p.stat().st_mode & 0o777) for p in kept])

    config(f'model = "ollama/{fake.MODEL}"\nhome = "koi"\n')
    with report.check("hub", "a plugin is added") as c:
        shell = next((n for n in ("plugin", "plugins") if n in said), None)
        slash = next((n for n in ("plugin", "plugins") if n in names), None)
        if not shell and not slash:
            lacks("there is neither `rewind plugin` nor /plugin")
        till = HOME / "till"
        make_plugin(till)
        c.must(shell, "`rewind plugin` is there")
        code, out = app(shell, "show", str(till), cwd=shop)
        c.fact("what `show` says", " / ".join(line.strip() for line in out.split("\n") if line.strip())[:900])
        c.need("TILL-HOOK" in out, "it can be looked at first, with the exact command of its hook")
        c.need("till" not in app(shell, "list", cwd=shop)[1], "looking installs nothing")
        code, out = app(shell, "add", str(till), "--yes", cwd=shop)
        c.need(code == 0, "adding it ends with code 0", (code, out.strip()[-200:]))
        code, out = app(shell, "list", cwd=shop)
        c.need("till" in out, "it is in the list", out.strip()[:200])
        with Term([], shop) as s:
            c.term = s
            s.approve()
            c.need("count" in " ".join(listed(s)), "its command is in the list of the interface")
            if slash:
                s.type(f"/{slash}", enter=True)
                s.run(1)
            c.see(s)
        c.need(app(shell, "remove", "till", stdin="y\n", cwd=shop)[0] == 0, "it can be removed")
        c.need("till" not in app(shell, "list", cwd=shop)[1], "and is gone from the list")

    with report.check("hub", "a workflow without the interface") as c:
        if "workflow" not in said:
            lacks("there is no `rewind workflow`")
        f = survey(shop)
        try:
            code, out = app("workflow", cwd=shop)
            c.need("survey" in out, "it lists the workflow of the project", out.strip()[:200])
            n = len(fake.chats())
            code, out = app("workflow", "survey", "--yes", cwd=shop, timeout=120)
            c.fact("what it said", " / ".join(line.strip() for line in out.split("\n") if line.strip())[-600:])
            c.need(code == 0, "it ends with code 0", code)
            asked = [b for b in fake.chats()[n:] if "look at the" in json.dumps(b)]
            c.need(len(asked) >= 2, "both agents reached the model", len(asked))
        finally:
            f.unlink()

    with report.check("hub", "a fake guest works inside Rewind") as c:
        # It stands where the installer of the real one would put it, and speaks the same protocol.
        program = HOME / ".local/bin/qodercli"
        program.parent.mkdir(parents=True, exist_ok=True)
        program.write_text("#!/usr/bin/python3\n" + Path(fake.__file__).read_text())
        program.chmod(0o755)
        try:
            with Term([], shop) as s:
                c.term = s
                c.shows(s, HOME_WORDS)
                s.run(1)
                if "guests" not in names:
                    lacks("/guests is not in the list of commands")
                s.type("/guests ", enter=True)
                c.shows(s, r"Qoder CLI", "the program that is installed is found, without starting it")
                s.run(0.5)
                c.see(s, "found")
                s.clear()
                s.type("/model guest:qoder", enter=True)
                s.run(1)
                s.send("write the file")
                s.wait(r"GUEST-DONE|\by +yes|1 +Yes", 30)
                for _ in range(3):
                    if s.find("GUEST-DONE"):
                        break
                    s.run(0.8)
                    c.see(s, "question")
                    s.answer()
                    s.run(1.5)
                c.shows(s, r"GUEST-DONE", "its answer is in the conversation", 30)
                s.run(0.5)
                c.see(s, "done")
                c.need(not (shop / "guest.txt").exists(), "what it wrote is not in the folder")
                s.type("/diff", enter=True)
                c.shows(s, r"guest\.txt", "but in a step, which can be looked at and rewound")
        finally:
            program.unlink()

    with report.check("hub", "a workflow with the crew view") as c:
        f = survey(shop)
        fake.Fake.pace = 0.15
        try:
            with Term([], shop) as s:
                c.term = s
                s.approve()
                s.run(2)
                if "survey" not in listed(s):
                    lacks("a workflow in .rewind/workflows does not appear in the list of commands")
                n = len(fake.chats())
                s.type("/survey ", enter=True)
                c.shows(s, r"Start the workflow", "it asks before it starts", 20)
                s.run(0.8)
                c.see(s, "before it starts")
                c.need(s.find("Look") and s.find(r"\b2\b"), "it says first which phases and how many agents there will be")
                s.answer()
                s.run(1.5)
                c.see(s, "at work")
                s.type("/agents", enter=True)
                c.shows(s, r"Read the cart", "the crew view names the first agent")
                c.shows(s, r"Read the receipt", "and the second")
                c.see(s, "crew")
                s.run(6)
                c.see(s, "crew at the end")
                asked = [b for b in fake.chats()[n:] if "look at the" in json.dumps(b)]
                c.need(len(asked) >= 2, "both agents reached the model", len(asked))
                s.keys("esc", pause=0.8)
                c.see(s, "back in the conversation")
        finally:
            fake.Fake.pace = 0.004
            f.unlink()


def survey(shop):
    f = shop / ".rewind/workflows/survey.js"
    f.parent.mkdir(parents=True, exist_ok=True)
    f.write_text("""export const meta = { name: 'survey', description: 'Two agents look at the shop', phases: [{ title: 'Look' }] }
phase('Look')
const found = await parallel([
  () => agent('look at the cart', { label: 'Read the cart' }),
  () => agent('look at the receipt', { label: 'Read the receipt' }),
])
return { found: found.length }
""")
    return f


def make_plugin(at):
    def put(path, text):
        (at / path).parent.mkdir(parents=True, exist_ok=True)
        (at / path).write_text(text)

    put(".claude-plugin/plugin.json", json.dumps({"name": "till", "version": "1.0.0", "description": "Counts the till"}))
    put("commands/count.md", "---\ndescription: Count the till\n---\nTILL-COMMAND: count it.\n")
    put("skills/till/SKILL.md", "---\nname: till\ndescription: How the till is counted\n---\nTILL-SKILL\n")
    put("hooks/hooks.json", json.dumps({"hooks": {"Stop": [{"hooks": [{"type": "command", "command": "echo TILL-HOOK >> /tmp/till-hook.txt"}]}]}}))
