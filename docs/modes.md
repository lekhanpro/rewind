# Modes and teams

## How much it does by itself

Shift+tab goes from one mode to the next, and `/mode` shows them on a bar. The mode stands at the lower left, or in front of the model on the home screen. `mode = "edits"` in your config, or `--mode edits`, begins in one. A project cannot set it.

| Mode | Your folder | The network and MCP tools |
|---|---|---|
| ask first | `/apply` copies the work, after you have seen it | You are asked |
| accept edits | Finished work is copied when a turn ends | You are asked |
| auto | As with accept edits | A check answers for you, and asks you when in doubt |
| plan | Nothing changes. It reads, and writes a plan | You are asked |

In every mode the agent works on a copy of your project, in a sandbox, and `/unapply` takes the last copying back.

**What is never copied by itself**, also in auto:

- anything, when the last test or check failed or the turn broke off
- anything, when you have changed one of the same files in the meantime
- anything, when one of the files can start something by itself, such as a git hook, `.envrc`, an editor's tasks, a CI workflow, or the settings of a coding agent
- commits, branches and tags of the agent. `/apply` offers those

It says so in one line, and `/apply` shows the rest. A `Makefile` or `package.json` is copied: it does nothing before you start it.

**The check in auto** is a request to your model that sees only what you said and what is about to happen, not what the agent says about it, so a web page that has talked the agent into something cannot talk to the check. A clear yes counts as yours for that one time and is noted in the conversation. Everything else becomes a question to you, with the reason: a no, an unclear answer, an error, or 40 seconds without one. The usual sources of packages, such as crates.io, PyPI and npm, need no check when a command names them as the only hosts it wants.

It is a second look by a model and can be wrong in both directions. It costs one small request each time, which `/cost` counts. These are never left to it: addresses on your own machine and network, programs that want to be reached from your browser, hooks, starting guests, and workflows.

**After a plan**, enter on the empty line asks how it should be built.

## Teams

`/team add accounts with a login page` lets your model direct the work instead of doing it. It divides it into parts that touch different files and gives each to a lead, one of your companions. A lead can start helpers of its own, up to the number that `helpers` under `[tools]` allows to work at the same time. When all have reported, the model puts the parts together, runs the tests, and has somebody check the result who wrote none of it.

- `/team` alone asks how many should lead, `/team 3 <work>` says it: 2 to 6. Without a number the model decides.
- `alt+c` shows the team: each lead with what its helpers do, and all of them below. There you can read along, stop one, or tell it something.
- `@Mochi keep the old names` goes to that lead alone, from the prompt.
- Every lead and helper has a copy of the project of its own. What two of them changed in the same file is reported as a conflict to the one above, and nothing is overwritten.
- The leads work with your model, helpers with that of `/helpers` if you chose one.
- A team uses several times the tokens of one agent. It pays off for work with parts that do not depend on each other, and not for a small fix.
