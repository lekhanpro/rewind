"""Holds what our tests said against the schemas that the makers publish, in both directions: what Rewind sends, and what
the fake guests send in place of the real ones.

    REWIND_GUEST_LOG=<folder> cargo test -p rw-guests --test guests
    uv run --with jsonschema python crates/guests/tests/check.py <folder> <acp schema.json> <codex schema folder>

The schema of ACP is crates/acp/tests/schema/v1.json. Those of Codex are codex-rs/app-server-protocol/schema/json in its
repository. Claude Code publishes none.
"""

import collections
import glob
import json
import sys

import jsonschema

logs, acp, codex = sys.argv[1:]
bad = collections.Counter()
good = collections.Counter()


def check(schema, value, what):
    errors = list(jsonschema.validators.validator_for(schema)(schema).iter_errors(value))
    if not errors:
        good[what] += 1
        return
    best = jsonschema.exceptions.best_match(errors)
    bad[f"{what}: {best.message[:200]} at {list(best.absolute_path)}"] += 1


def lines(name):
    for path in sorted(glob.glob(f"{logs}/*-{name}.py.log")):
        yield None, None
        for line in open(path):
            yield json.loads(line)


# Agent Client Protocol
schema = json.load(open(acp))
defs = schema["$defs"]
sides = {}
for name, d in defs.items():
    if "x-method" in d:
        sides.setdefault(d["x-method"], {})[name] = d["x-side"]


def of_acp(method, ending):
    names = [n for n in sides.get(method, {}) if n.endswith(ending)]
    return {**schema, "$ref": f"#/$defs/{names[0]}"} | {} if names else None


def bare(name):
    return {"$defs": defs, "$ref": name}


asked = {}
for way, message in lines("acp"):
    if way is None:
        asked = {}
        continue
    method = message.get("method")
    if method:
        asked[(way, json.dumps(message.get("id")))] = method
        ending = "Request" if "id" in message else "Notification"
        found = of_acp(method, ending)
        if found:
            check(bare(found["$ref"]), message.get("params"), f"acp {way} {method}")
        else:
            good[f"acp {way} {method} (unknown to the schema)"] += 1
    elif "result" in message:
        method = asked.get(("out" if way == "in" else "in", json.dumps(message["id"])))
        found = method and of_acp(method, "Response")
        if found:
            check(bare(found["$ref"]), message["result"], f"acp {way} answer to {method}")

# Codex
load = lambda name: json.load(open(f"{codex}/{name}.json"))
requests, asks, notes = load("ClientRequest"), load("ServerRequest"), load("ServerNotification")
answers = {
    "item/commandExecution/requestApproval": load("CommandExecutionRequestApprovalResponse"),
    "item/fileChange/requestApproval": load("FileChangeRequestApprovalResponse"),
    "item/tool/requestUserInput": load("ToolRequestUserInputResponse"),
}
asked = {}
for way, message in lines("codex"):
    if way is None:
        asked = {}
        continue
    method = message.get("method")
    if method and way == "in" and "id" in message:
        check(requests, message, f"codex in {method}")
    elif method and way == "out" and "id" in message:
        asked[message["id"]] = method
        check(asks, message, f"codex out {method}")
    elif method and way == "out":
        check(notes, message, f"codex out {method}")
    elif way == "in" and "result" in message and asked.get(message["id"]) in answers:
        method = asked[message["id"]]
        check(answers[method], message["result"], f"codex in answer to {method}")

for what, count in sorted(good.items()):
    print(f"  ok {count:5} {what}")
for what, count in sorted(bad.items()):
    print(f" BAD {count:5} {what}")
sys.exit(bool(bad))
