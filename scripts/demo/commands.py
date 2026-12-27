"""Every slash command, in a project that has instructions, notes, hooks, agents, a command, a skill and an MCP server. The model is the fake
one of fake.py, which keeps what it was sent: so that not only the words on the screen count, but what really arrived."""

import json
import subprocess
from pathlib import Path

import fake
from project import HOME, RULE, changed, config, hashes
from report import Skip
from term import *

CONFIG = f"""model = "ollama/{fake.MODEL}"
home = "koi"

[mcp_servers.stamps]
command = "/usr/bin/python3"
args = ["/demo/scripts/demo/fake.py", "mcp"]
"""
NOTE = "The shop closes at six"
OUTSIDE = Path("/tmp/hook-outside.txt")


def listed(s, patience=40):
    """Every name in the list that / opens. Until the session has opened, only what the interface does itself is in it: without waiting for
    the rest a feature would seem to be missing."""
    end = s.now() + patience
    names = walk(s)
    while "context" not in names:
        if s.now() > end:
            raise Failure(f"the list of commands was not complete after {patience} s: {', '.join(names)}")
        s.run(0.5)
        names = walk(s)
    return names


def walk(s):
    s.type("/", pause=0.4)
    names = []
    for _ in range(80):
        row = [line for line in s.term.lines() if re.match(r"\s*▸ /[a-z]", line)]
        if not row:
            break
        name = re.search(r"/([\w:-]+)", row[-1])[1]
        if name in names:
            break
        names.append(name)
        s.key("down")
        s.run(0.04)
    s.clear()
    return names


def system(body):
    return "\n".join(fake.words(m) for m in body["messages"] if m["role"] in ("system", "developer"))


def said(body):
    return "\n".join(fake.words(m) for m in body["messages"] if m["role"] == "user")


class Commands:
    def __init__(self, report, shop):
        self.report, self.shop, self.seen = report, shop, set()

    def open(self, *args):
        return Term(list(args), self.shop)

    def check(self, name, what, s, start=True):
        """A check of /name that starts with an empty composer and nothing open."""
        self.seen.add(name)
        c = self.report.check("commands", f"/{name}: {what}")
        c.term = s
        s.clear()
        s.run(0.15)
        return c

    def ask(self, c, s, text, answer, timeout=30):
        """Sends a prompt and waits for the end of the run. Returns the requests it made."""
        n = len(fake.chats())
        s.send(text)
        c.shows(s, answer, timeout=timeout)
        s.wait(r"esc to stop", 15, gone=True)
        s.run(0.4)
        return fake.chats()[n:]


def run(report, shop):
    config(CONFIG)
    begin = hashes(shop)
    k = Commands(report, shop)
    with k.open() as s:
        with report.check("commands", "asks before anything of the project may run") as c:
            c.term = s
            asked = s.approve(lambda s: c.see(s))
            every = "\n".join(asked)
            c.need(len(asked) == 3, "three questions: two hooks and one server", len(asked))
            c.need("hook-in-the-sandbox" in every and "hook-outside" in every, "each hook is shown with its exact command")
            c.need("fake.py" in every, "the MCP server is shown with its command")
            c.need(".rewind/hooks.json" in every, "it says where the hooks are written")
        s.wait(HOME_WORDS, 10)
        s.run(1.5)
        with report.check("commands", "/ lists the commands") as c:
            c.term = s
            s.type("/", pause=0.5)
            c.see(s)
            s.clear()
            began = s.now()
            names = listed(s)
            c.fact("until the list was complete, after the session had opened", f"{s.now() - began:.0f} s")
            c.need(len(names) >= 25, "there is a list", f"{len(names)}: " + ", ".join(names))
            c.need({"prices", "receipts"} <= set(names), "the project's own command and skill are in it")

        with k.check("help", "every key and command", s) as c:
            s.type("/help", enter=True)
            c.shows(s, r"Commands|Writing")
            s.run(0.4)
            c.see(s)
            shown = s.term.text()
            for _ in range(12):
                s.keys("pagedown", pause=0.12)
                shown += s.term.text()
            missing = [n for n in names if f"/{n}" not in shown]
            c.need(not missing, "it explains every command of the list", missing or "all there")
        with k.check("model", "lists what the server has, and changes", s) as c:
            s.type("/model", enter=True)
            c.shows(s, r"Which model\?|Type to search", "a list opens")
            c.shows(s, r"tiny-writer:3b", "the models of the local server are in the list")
            s.run(0.3)
            c.see(s)
            s.clear()
            s.type("/model ollama/tiny-writer:3b", enter=True)
            s.run(0.5)
            sent = k.ask(c, s, "say hello", r"It heard:")
            c.need(sent and sent[-1]["model"] == "tiny-writer:3b", "the next request goes to the new model", sent and sent[-1]["model"])
            s.type(f"/model ollama/{fake.MODEL}", enter=True)
            s.run(0.4)
        with report.check("commands", "instructions of the project reach the model") as c:
            c.need(RULE in system(sent[-1]), "the rule of AGENTS.md is in what the model was sent")
        with k.check("effort", "how hard it thinks", s) as c:
            s.type("/effort", enter=True)
            c.shows(s, r"no levels to choose from", "this model has no levels, and it says so")
            c.see(s)
        with k.check("context", "what fills the context", s) as c:
            s.type("/context", enter=True)
            s.run(1.8)
            c.shows(s, r"about [\d,]+ of [\d,]+ tokens")
            c.need("what you said" in s.term.text(), "with its parts")
            c.see(s)
        with k.check("cost", "tokens so far", s) as c:
            s.type("/cost", enter=True)
            s.run(1.8)
            c.shows(s, r"Received +[\d,]+ tokens")
            c.need(re.search(r"Replies +[1-9]", s.term.text()), "it counted the reply")
            c.see(s)

        with k.check("memory", "keeps a note and shows it", s) as c:
            s.type(f"/memory {NOTE}", enter=True)
            c.shows(s, r"Remembered")
            s.type("# Eggs are sold by the dozen", enter=True)
            c.shows(s, r"Eggs are sold by the dozen", "a line that begins with # is kept as well")
            s.run(0.3)
            s.type("/memory", enter=True)
            s.run(0.6)
            text = s.term.text().split("Memory")[-1]
            c.see(s)
            c.need(NOTE in text and "Eggs are sold" in text, "/memory lists both", " / ".join(text.split("\n")[1:5]))
            kept = list((HOME / ".local/share/rewind/memory").glob("*.md"))
            c.need(len(kept) == 1 and NOTE in kept[0].read_text(), "they are in a file of the user", kept and kept[0].name)
            c.need(changed(begin, hashes(shop)) == [], "and not in the project", changed(begin, hashes(shop)) or "it is unchanged")
        with k.check("agents", "shows who there is, and the model can use them", s) as c:
            s.type("/agents", enter=True)
            s.run(1)
            if not s.find("reviewer"):
                # Newer builds show who is at work now, and list them with a word more.
                c.see(s, "crew")
                c.need(s.find("at work"), "/agents shows who is at work", "nobody yet" if s.find("Nobody") else "the crew view")
                s.keys("esc", pause=0.6)
                s.type("/agents list", enter=True)
            c.shows(s, r"reviewer", "the project's agent is listed")
            c.need("explorer" in s.term.text() and "worker" in s.term.text(), "so are the two built in")
            c.need("looks for mistakes" in s.term.text(), "with what it is for")
            c.see(s)
            sent = k.ask(c, s, "delegate this to the reviewer", r"The reviewer is back")
            c.see(s, "at work")
            its = [b for b in sent if "You review code for this shop" in system(b)]
            c.must(its, "the agent of the file really ran, with its own instructions", f"{len(its)} requests")
            tools = sorted(t["function"]["name"] for t in its[0]["tools"])
            c.need("read" in tools and not {"write", "edit", "bash"} & set(tools), "with no other tools than the file allows", ", ".join(tools))
            c.need("REVIEW-REPORT" in json.dumps(sent[-1]), "its report went back to the first one")
        with k.check("hooks", "shows them, and they run where they should", s) as c:
            OUTSIDE.unlink(missing_ok=True)
            s.type("/hooks", enter=True)
            c.shows(s, r"hook-in-the-sandbox")
            text = s.term.text()
            c.see(s)
            c.need(re.search(r"on +\S+ .*hook-in-the-sandbox.*\n?.*in the sandbox", text), "the first is on, in the sandbox")
            c.need(re.search(r"on +\S+ .*hook-outside.*\n?.*outside the sandbox", text), "the second is on, outside of it")
            k.ask(c, s, "write hello.txt", r"LOCAL-DONE")
            c.see(s, "after a run")
            c.need(OUTSIDE.exists() and "finished" in OUTSIDE.read_text(), "the hook for the end ran outside")
            s.clear()
            s.type("/diff", enter=True)
            c.shows(s, r"Everything that changed")
            s.run(0.5)
            c.need(s.find("hook-in-the-sandbox.txt"), "what the hook in the sandbox wrote is part of the step")
            c.see(s, "its file is in the step")
            c.need(changed(begin, hashes(shop)) == [], "the real folder has none of it", changed(begin, hashes(shop)) or "it is unchanged")
        with k.check("diff", "everything that changed", s) as c:
            s.type("/diff", enter=True)
            c.shows(s, r"Everything that changed up to")
            c.shows(s, r"hello\.txt")
            c.shows(s, r"hello\.txt by the fake model", "with the new lines")
            c.see(s)
        with k.check("apply", "looks first, and no means no", s) as c:
            s.type("/apply", enter=True)
            c.shows(s, r"files? would change")
            s.run(0.6)
            c.see(s)
            s.key("esc")
            s.run(0.5)
            c.need(not (shop / "hello.txt").exists(), "after esc nothing was copied")
            s.type("/apply", enter=True)
            c.shows(s, r"files? would change")
            s.run(0.7)
            s.answer()
            c.shows(s, r"Applied \d+ files? to")
            c.need((shop / "hello.txt").exists() and (shop / "hello.txt").read_text() == "hello.txt by the fake model\n", "after yes the file is there")
        with k.check("unapply", "takes it back out", s) as c:
            s.type("/unapply", enter=True)
            c.shows(s, r"put the old files back")
            s.run(0.6)
            s.answer()
            c.shows(s, r"as it was before")
            c.see(s)
            c.need(changed(begin, hashes(shop)) == [], "the folder is what it was at the start", changed(begin, hashes(shop)) or "every file the same")
        if "apply-only" in names:
            with k.check("apply-only", "copies one file and leaves the other", s) as c:
                s.type("/apply-only hello.txt", enter=True)
                c.shows(s, r"Applied \d+ files? to|copied")
                c.see(s)
                c.need(changed(begin, hashes(shop)) == ["hello.txt"], "only that file is in the folder", changed(begin, hashes(shop)))
                s.type("/unapply", enter=True)
                c.shows(s, r"put the old files back")
                s.answer()
                c.shows(s, r"as it was before")
                c.need(changed(begin, hashes(shop)) == [], "and it can be taken back", changed(begin, hashes(shop)) or "every file the same")
        with k.check("mcp", "shows the server, and its tool works", s) as c:
            s.type("/mcp", enter=True)
            c.shows(s, r"stamps", "the server is listed")
            c.see(s)
            s.clear()
            n = len(fake.chats())
            s.send("ask for a stamp")
            c.shows(s, r"MCP-DONE|1 +Yes", timeout=20)
            if not s.find("MCP-DONE"):
                s.run(0.8)
                c.see(s, "question")
                s.answer()
                c.shows(s, r"MCP-DONE", timeout=20)
            c.need("STAMP-4711" in json.dumps(fake.chats()[n:]), "what the server answered reached the model")
        with k.check("skills", "shows what it has learned", s) as c:
            s.type("/skills", enter=True)
            c.shows(s, r"How receipts are made", "the project's skill is listed")
            c.see(s)
        with k.check("permissions", "what is allowed without asking", s) as c:
            s.type("/permissions", enter=True)
            c.shows(s, r"Network: you are asked for every command")
            c.need("works on a copy" in s.term.text(), "it says that files are a copy")
            c.see(s)
        with k.check("diagnostics", "who checks changed files", s) as c:
            s.type("/diagnostics", enter=True)
            c.shows(s, r"Diagnostics")
            s.run(0.4)
            c.see(s)
            body = s.term.text().split("Diagnostics")[-1].strip()
            c.need(len(body) > 20, "it says something about them", body.split("\n")[0])

        with k.check("check", "tests this step", s) as c:
            s.type("/check test -f hello.txt", enter=True)
            c.shows(s, r"Checked with test -f hello.txt.*passed", "a command that succeeds passes, on the files of the step")
            s.type("/check test -f never.txt", enter=True)
            c.shows(s, r"Checked with test -f never.txt.*failed", "one that does not fails")
            c.see(s)
        with k.check("autocheck", "tests after every change", s) as c:
            s.type("/autocheck test -f second.txt", enter=True)
            c.shows(s, r"Every change is tested with")
            k.ask(c, s, "write second.txt", r"second.txt is written")
            c.shows(s, r"test -f second.txt.*passed", "the change was tested by itself")
            c.see(s)
            s.clear()
            s.type("/autocheck", enter=True)
            c.shows(s, r"not tested by themselves any more", "without a command it is off again")
        with k.check("bisect", "finds the step that broke it", s) as c:
            s.type("/bisect test ! -f second.txt", enter=True)
            c.shows(s, r"broke it", timeout=30)
            s.run(0.8)
            c.see(s)
            line = next(line.strip() for line in s.term.lines() if "broke it" in line)
            c.need(re.search(r"Step \d+ broke it", line), "it names the step", line)
        with k.check("mode", "finished work arrives by itself", s) as c:
            s.type("/mode", enter=True)
            c.shows(s, r"How much may it do by itself")
            s.keys("right", pause=0.9)
            c.see(s)
            s.keys("enter", pause=0.4)
            c.shows(s, r"Accept edits", "the mode is in the last line")
            before = hashes(shop)
            k.ask(c, s, "write bread.txt", r"LOCAL-DONE")
            c.shows(s, r"Applied \d+ files? to", "it says that the files were copied", 15)
            c.need((shop / "bread.txt").exists(), "the file is in the real folder, without /apply")
            s.type("/unapply", enter=True)
            c.shows(s, r"1 +Yes", timeout=10)
            s.run(0.6)
            s.answer()
            c.shows(s, r"as it was before")
            c.need(not changed(before, hashes(shop)), "/unapply takes it back")
            s.type("/mode ask", enter=True)
            c.shows(s, r"Works on a copy")
            k.ask(c, s, "write cake.txt", r"cake.txt is written")
            s.run(2)
            c.need(not (shop / "cake.txt").exists(), "asking first, nothing arrives by itself")
        with k.check("team", "companions lead helpers", s) as c:
            before = hashes(shop)
            s.type("/team", enter=True)
            c.shows(s, r"How many shall lead")
            s.keys("right", pause=0.9)
            c.see(s, "how-many")
            s.keys("enter", pause=0.3)
            s.type("open a bakery", enter=True)
            c.shows(s, r"@Mochi", "the prompt says how to speak to a lead", 20)
            s.keys("alt+c", pause=2)
            c.shows(s, r"Mochi, The flour", "the crew view names the first lead", 10)
            c.shows(s, r"Biscuit, The sugar", "and the second")
            c.shows(s, r"leads 1 helper", "with what they lead")
            c.see(s, "crew")
            s.keys("esc", pause=0.3)
            c.shows(s, r"TEAM-DONE", "all of it comes together", 60)
            s.type("/diff", enter=True)
            c.shows(s, r"flour.txt", "the work of a helper of the first lead is there", 15)
            c.shows(s, r"sugar.txt", "and that of the second")
            c.need(not changed(before, hashes(shop)), "your folder is as it was")
        with k.check("plan", "thinks and changes nothing", s) as c:
            s.type("/plan", enter=True)
            c.shows(s, r"Only reads", "without words it switches the mode")
            s.type("/plan", enter=True)
            c.shows(s, r"Works on a copy", "and back")
            sent = k.ask(c, s, "/plan round the prices", r"PLAN: first look")
            c.see(s)
            tools = sorted(t["function"]["name"] for t in sent[-1].get("tools", []))
            c.need(not {"write", "edit"} & set(tools), "the model has no tool to change files", ", ".join(tools))
        with k.check("prices", "a command of the project", s) as c:
            sent = k.ask(c, s, "/prices eggs and milk", r"It heard:")
            c.see(s)
            c.need("PRICES-COMMAND: look over the prices of eggs and milk." in said(sent[-1]), "its text went to the model, with what was typed after it")
        with k.check("receipts", "a skill of the project", s) as c:
            sent = k.ask(c, s, "/receipts", r"It heard:")
            c.need("RECEIPTS-SKILL: run receipt.py." in said(sent[-1]), "its text went to the model")
            c.see(s)
        with k.check("init", "writes AGENTS.md, in the copy", s) as c:
            k.ask(c, s, "/init", r"AGENTS.md is written")
            c.see(s)
            c.need("Written by the fake model" not in (shop / "AGENTS.md").read_text(), "the real one is untouched")
            s.clear()
            s.type("/check grep -q fake AGENTS.md", enter=True)
            c.shows(s, r"grep -q fake AGENTS.md.*passed", "the step has the new one")
        with k.check("compact", "makes room", s) as c:
            n = len(fake.chats())
            s.type("/compact", enter=True)
            c.shows(s, r"is summarised for the model|[Nn]othing to|too short|[Nn]ot enough", timeout=30)
            c.see(s)
            c.must(s.find("is summarised for the model"), "it made a summary")
            c.need(len(fake.chats()) > n, "with the help of the model")
            sent = k.ask(c, s, "say something", r"It heard: .*say something")
            c.need("HANDOVER" in json.dumps(sent[-1]), "the next request has the summary")
            c.need("eggs and milk" not in json.dumps([m for m in sent[-1]["messages"] if m["role"] != "user"]), "and not the long answers before it")
        with k.check("copy", "the last answer", s) as c:
            n = len(s.log)
            s.type("/copy", enter=True)
            c.shows(s, r"Copied the last answer")
            c.see(s)
            out = b"".join(d for _, kind, d in s.log[n:] if kind == "out")
            m = re.search(rb"\x1b\]52;[^;]*;([A-Za-z0-9+/=]+)", out)
            import base64
            text = base64.b64decode(m[1]).decode() if m else ""
            c.need("It heard:" in text, "the terminal was handed the text for the clipboard", text[:80] or "nothing was sent")
        with k.check("export", "writes the conversation", s) as c:
            s.type("/export talk.md", enter=True)
            s.run(0.8)
            c.see(s)
            f = shop / "talk.md"
            c.must(f.exists(), "talk.md is in the project")
            c.need("say something" in f.read_text() and "It heard" in f.read_text(), "with what both said", f"{len(f.read_text())} characters")
            f.unlink()
        with k.check("race", "gets ready, and esc lets go of it", s) as c:
            s.type("/race 99", enter=True)
            c.shows(s, r"2 to 16 lanes", "it refuses 99 lanes")
            s.type("/race 2 true", enter=True)
            c.shows(s, r"Race of 2 lanes|What should 2 lanes try")
            c.see(s)
            s.keys("esc", pause=0.5)
            c.need(not s.find("Race of 2 lanes|2 lanes try"), "esc lets go of it")
        with k.check("pets", "a slider with each of them and its trick", s) as c:
            s.type("/pets", enter=True)
            c.shows(s, r"Hue the chameleon")
            s.run(1.5)
            c.see(s, "Hue")
            for name, wait in (("Mochi", 2.2), ("Biscuit", 1.5), ("Pip", 1.6), ("Tako", 1.5), ("Axo", 1.5), ("Boo", 2.4)):
                s.keys("right", pause=wait)
                c.shows(s, name + " the ")
                c.see(s, name)
            s.keys("left", pause=0.15)
            c.see(s, "on the way")
            s.run(1)
            s.keys("enter", pause=0.6)
            c.shows(s, r"Axo the axolotl keeps you company", "the one in the middle stays")
            c.need(not s.term.wrong(), "a real terminal would accept every picture command", s.term.wrong()[:2] or "all accepted")
            s.type("/pets hide", enter=True)
            c.shows(s, r"Axo went for a walk")
            s.run(0.5)
            away = len(s.term.shown())
            s.type("/pets hue", enter=True)
            c.shows(s, r"Hue the chameleon keeps you company")
            s.run(1)
            c.need(len(s.term.shown()) > away, "its picture went and came back", f"{away} pictures, then {len(s.term.shown())}")
        with k.check("find", "looks through the conversation", s) as c:
            s.type("/find AGENTS", enter=True)
            c.shows(s, r"AGENTS\.md is written")
            c.see(s)
            s.keys("esc", pause=0.4)
        with k.check("history", "earlier prompts", s) as c:
            s.type("/history", enter=True)
            c.shows(s, r"Which prompt was it|say something")
            c.see(s)
            s.keys("esc", pause=0.4)
        with k.check("rewind", "opens the tape", s) as c:
            s.clear()
            s.type("/rewind", enter=True)
            c.shows(s, r"Time travel")
            c.see(s)
            s.keys("esc", pause=0.5)
            c.need(not s.find("Time travel"), "esc comes back to now")
        with k.check("fallback", "who goes on after a limit", s) as c:
            s.type("/fallback", enter=True)
            c.shows(s, r"goes on after a limit|tiny-", timeout=20)
            s.run(1.5)
            c.see(s)
            s.keys("enter", pause=0.6)
            c.shows(s, r"goes on when a limit is reached", "the marked model is on the list")
            s.type("/fallback off", enter=True)
            c.shows(s, r"limit is waited for", "and off again")
        with k.check("helpers", "a model of their own for helpers", s) as c:
            s.type("/helpers", enter=True)
            c.shows(s, r"tiny-", timeout=20)
            s.run(0.6)
            c.see(s)
            s.keys("esc", pause=0.4)
        with k.check("rename", "a name for the session", s) as c:
            s.type("/rename Eggs by the dozen", enter=True)
            c.shows(s, r"Eggs by the dozen")
            c.see(s)
        with k.check("btw", "a side question stays out of the conversation", s) as c:
            steps = len(fake.chats())
            s.type("/btw how many eggs are there", enter=True)
            c.shows(s, r"It heard:.*eggs are there", "it is answered on a page of its own", 30)
            c.see(s)
            c.need(len(fake.chats()) == steps + 1, "with one request")
            s.keys("esc", pause=0.6)
            c.need(not s.find("eggs are there"), "nothing of it is in the conversation")
        with k.check("goal", "goes on until a command succeeds", s) as c:
            s.type("/goal check: true", enter=True)
            c.shows(s, r"[Rr]eached|[Gg]oal", timeout=40)
            s.wait(r"esc to stop", 30, gone=True)
            s.run(0.6)
            c.see(s)
            s.type("/goal off", enter=True)
            s.run(0.5)
        with k.check("loop", "repeats a prompt until it is told to stop", s) as c:
            n = len(fake.chats())
            s.type("/loop 1m say something", enter=True)
            c.shows(s, r"It heard:.*say something", timeout=40)
            s.wait(r"esc to stop", 20, gone=True)
            s.type("/loop", enter=True)
            s.run(0.8)
            c.see(s)
            c.need(len(fake.chats()) > n, "the first round is at once")
            s.keys("esc", pause=0.4)
            s.type("/loop off", enter=True)
            s.run(0.6)
            c.need(s.find("[Ll]oop|repeats|over|stopped"), "it says that it is over")
        with k.check("status", "what is set, in one place", s) as c:
            s.type("/status", enter=True)
            c.shows(s, r"Companion\s+Hue the chameleon")
            c.see(s)
            s.keys("esc")
        with k.check("vim", "keys of Vim", s) as c:
            s.type("/vim", enter=True)
            c.shows(s, r"Vim keys on")
            s.type("hello world")
            s.keys("esc", "0", "d", "w", pause=0.15)
            c.need(s.find("world") and not s.find("hello world"), "dw deletes a word")
            c.see(s)
            s.keys("i", pause=0.1)
            s.keys("ctrl+u", "ctrl+e", "ctrl+u", pause=0.1)
            s.type("/vim", enter=True)
            c.shows(s, r"Vim keys off")
        with k.check("theme", "from inside a conversation", s) as c:
            s.type("/theme", enter=True)
            c.shows(s, r"Which theme\?")
            s.run(1.5)
            c.see(s)
            s.keys("esc", pause=0.8)
            c.need(s.find("It heard|say something|Copied"), "esc goes back to the conversation")
        with k.check("undo", "the last prompt is taken back", s) as c:
            s.type("/undo", enter=True)
            c.shows(s, r"Undone")
            c.need(s.find("say something"), "and can be changed")
            c.see(s)
        with k.check("new", "starts over", s) as c:
            s.type("/new", enter=True)
            c.shows(s, HOME_WORDS)
            s.run(1.5)
            c.see(s)
            c.need(not s.find("It heard"), "the conversation is gone from the screen")
        with k.check("quit", "leaves", s) as c:
            s.type("/quit", enter=True)
            code = s.wait_exit(10)
            c.need(code == 0, "with code 0", code)
            c.need(not s.left_behind(), "the terminal is as it was", s.left_behind() or "nothing left behind")
            c.need(changed(begin, hashes(shop)) == [], "after all of this the project is as it was at the start", changed(begin, hashes(shop)) or "every file the same")
    with k.open() as s:
        with report.check("commands", "the next session") as c:
            c.term = s
            c.shows(s, HOME_WORDS)
            c.need(not s.find("Yes, now and in the future"), "asks about nothing again")
            s.run(1.5)
            sent = k.ask(c, s, "say good morning", r"It heard:")
            c.need(NOTE in system(sent[-1]) and "Eggs are sold" in system(sent[-1]), "the notes of /memory reached the model")
            c.see(s)
        with k.check("memory", "forgets", s) as c:
            s.type("/memory forget 1", enter=True)
            c.shows(s, r"Forgotten: .*closes at six")
            c.see(s)
        with k.check("sessions", "opens the last one", s) as c:
            s.type("/sessions", enter=True)
            c.shows(s, r"Which session\?")
            c.shows(s, r"\d+ steps")
            s.run(0.4)
            c.see(s, "list")
            s.key("enter")
            c.shows(s, r"It heard|is written|LOCAL-DONE|PLAN:", "the old conversation is there again", 15)
            s.run(0.5)
            c.see(s)
            s.keys("ctrl+c", "ctrl+c", pause=0.1)
            s.wait_exit(8)
    with k.open() as s:
        s.wait(HOME_WORDS, 15)
        s.run(1.5)
        for name in ("review", "migrate", "research"):
            if name in names:
                with k.check(name, "a workflow that comes with it: shows its plan, and no means no", s) as c:
                    n = len(fake.chats())
                    s.type(f"/{name} the cart", enter=True)
                    c.shows(s, r"Start the workflow", "it asks before it starts", 20)
                    s.run(0.8)
                    c.see(s)
                    c.need(s.find(r"agents?\b"), "with how many agents there will be")
                    s.key("esc")
                    s.run(1.5)
                    c.need(len(fake.chats()) == n, "after esc no agent was started", f"{len(fake.chats()) - n} requests")
                    c.need(not s.find("Start the workflow"), "and the question is gone")
        if "jobs" in names:
            with k.check("jobs", "what runs in the background", s) as c:
                s.type("/jobs", enter=True)
                c.shows(s, r"(?i)keep running|nothing.*run|no programs?", "it says what runs, or that nothing does", 10)
                s.run(0.6)
                c.see(s)
            with k.check("jobs", "a server the agent keeps running", s) as c:
                k.ask(c, s, "serve the shop", r"SERVE-DONE")
                s.type("/jobs", enter=True)
                c.shows(s, r"web.*:8000", "it is listed with its port", 15)
                s.run(0.6)
                c.see(s)
                s.clear()
                s.type("/jobs stop web", enter=True)
                s.run(3)
                s.type("/jobs", enter=True)
                s.run(1.5)
                c.need(not s.find(r"web.*:8000") or s.find(r"web.*ended"), "and can be stopped")
        with k.check("apply", "brings a commit of the agent", s) as c:
            log = lambda: subprocess.run(["git", "log", "--format=%s by %an"], cwd=shop, capture_output=True, text=True).stdout.split("\n")[:-1]
            old, files = log(), hashes(shop)
            k.ask(c, s, "add the hours and commit it", r"COMMIT-DONE")
            c.need(log() == old, "the real repository has nothing of it yet", len(log()))
            s.type("/apply", enter=True)
            c.shows(s, r"Yes, with 1 commit", "it offers the commit as well", 15)
            s.run(0.8)
            c.see(s)
            s.answer()
            c.shows(s, r"1 commit to main", timeout=15)
            c.see(s, "brought")
            c.need(log() == ["Say when the shop closes by Sam", *old], "the commit is in the real repository", log()[0])
            s.type("/unapply", enter=True)
            c.shows(s, r"1 +Yes", timeout=10)
            s.run(0.6)
            s.answer()
            c.shows(s, r"as it was before")
            c.need(log() == old and not changed(files, hashes(shop)), "and /unapply takes it back", log()[0])
        if "workflow" in names:
            with k.check("workflow", "lists them", s) as c:
                s.type("/workflow ", enter=True)
                c.shows(s, r"review", "those that come with it are listed", 10)
                c.see(s)
        if "guests" in names:
            with k.check("guests", "other agents on this computer", s) as c:
                s.type("/guests ", enter=True)
                c.shows(s, r"(?i)guests?|agents", timeout=10)
                s.run(1)
                c.see(s)
                c.need(not (HOME / ".claude").exists(), "looking for them started none")
    # These have pages of their own, which are tried with fake servers there.
    rest = [n for n in names if n not in k.seen | {"connect", "plugins", "plugin"}]
    for n in rest:
        report.skip("commands", f"/{n}", "This script does not know this command yet, so nobody tried it.")
