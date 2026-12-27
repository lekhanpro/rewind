# Changelog

Notable changes for people who use Rewind. Versions follow [Semantic Versioning](https://semver.org); before 1.0 a new minor version may change settings and commands.

## 0.3.0 (2026-12-27)

It can do more by itself, with a team if you like, and choosing something is nicer.

- Modes: shift+tab goes through ask first, accept edits, auto and plan, and `/mode` shows them. With accept edits, finished work is copied into your folder when a turn ends, unless a test failed, you changed the same files, or a file could start something by itself. In auto a check by your model also answers questions about the network and MCP tools, and asks you when in doubt. [What each does and what not](docs/modes.md).
- After a plan, enter asks how it should be built.
- Teams: `/team <work>` has your companions lead a part of the work each, with helpers of their own. `alt+c` shows them with what they do, and `@Mochi <text>` speaks to one of them.
- `/effort` is a bar that answers every change, and turns whole at the far end.
- Every command has a motion of its own that does what it does: `/undo` runs backwards, `/diff` parts in red and green, `/apply` lands. It plays when you run it, and for the marked one in the list of `/`. `reduced_motion` turns all of them off.
- What is marked in a list is shown below it: prices and context of a model as bars, with left and right for the effort, the chain of `/fallback`, the length of a session, all of an earlier prompt, the pulse of a program that runs.
- `/cost` and `/context` as pictures, with the same exact numbers.
- ctrl+s puts a draft aside and brings it back. Several questions at once say how many there are.
- The highest effort stands out in the status line, as it costs the most.

## 0.2.0 (2026-12-27)

The first version that was used with real models, and what that taught us.

- The agent can search the web, with a key of your own for Tavily or your own SearXNG. `rewind keys add tavily` or `[search]` in the config sets it up; without it nothing changes.
- Values that look like secrets in files and output are replaced with placeholders before they go to the provider, and put back in the files and commands of the agent. `hide_secrets = false` turns it off. [What it finds and what not](docs/secrets.md).
- When MCP servers bring so many tools that their descriptions take more than 5 percent of the context, the model gets a list of names and adds the tools it needs. `mcp_percent` under `[tools]` sets the limit.
- `/rename` gives a session a name of your own, ctrl+x in the list of `/sessions` deletes one, and both lists say how much room each takes. `rewind sessions` has `--rename`, `--delete` and `--clean` for the same.
- `/helpers` or `helper_model` in your config gives helpers a cheaper model of their own.
- `/btw` answers a side question about the conversation, also while the agent works, and keeps it out of the conversation.
- `rewind run --max-cost` ends a run that has cost enough, and `--schema` makes its answer JSON of a given shape.
- `rewind sessions --from claude` and `--from codex` list the conversations of those agents about a project, and `--import` goes on from one.
- The agent can ask you a question with a few answers to choose from, or your own words, and goes on in the same turn.
- `/goal check: make test` has the agent work, round after round, until that command succeeds, and `/goal <text>` until it can show that the goal is reached. It says why when it stops before that. In scripts: `rewind run --goal "check: make test"`.
- The middle of a long command output is no longer lost: the agent finds the whole of it, up to 4 MB, in a file outside your project.
- When a provider says that the conversation is too long for the model, the older parts are shortened and it is asked again, instead of stopping.
- The agent can look up where something is defined, who uses it and what it is, with the language servers that you have installed, and get a short map of the code without any.
- Hooks can run when a session starts and ends, before older steps are summarised, when you are needed and when a helper is done: `SessionStart`, `SessionEnd`, `PreCompact`, `Notification` and `SubagentStop`, as in Claude Code.
- ``!`command` `` lines in skills and commands run in the sandbox before the model reads the text, once you have agreed, and `allowed-tools` lets a skill use web pages, web search and MCP tools without a question for one turn.
- `/loop 10m check the build` sends a prompt every 10 minutes while the session is open, 24 times unless you say otherwise. It says when the next round is, waits for work that is under way, and ends with esc or `/loop off`.
- When a program that the agent keeps running ends, or prints a line that the agent asked about, the agent hears of it at its next turn. If it asked to be woken and nothing is at work, that turn begins by itself, once.
- Commands can reach single hosts instead of the whole network. You are asked for each by name, for one command or until you quit, and `allow_hosts` in your config names those that need no question. [What it does and what not](docs/network.md).
- The agent can work programs that ask for input, such as `npm create vite`, in a terminal. Choose one in `/jobs` to type into it yourself, and ctrl+] hands it back.
- On the pages of `/diff` and `/apply`: `/` searches, `f` folds what is the same, `[` and `]` go from file to file, and `c` writes a comment on the marked line. `s` sends all comments to the agent as one prompt.
- `/fallback`: another of your models goes on when the chosen one has reached a limit or cannot be reached, in the middle of the work if need be. It is off until you name somebody.
- `/pets` replaces `/buddy` and `/pet`: a slider with seven companions, each with a trick of its own.
- `/status`, `/rewind`, `/find` and `/history`, and the names people know from other agents, such as `/clear` and `/resume`.
- A first start without a model opens the home screen with the ways to get one, instead of questions in plain text.
- Limits and errors of providers in one plain sentence, with what to do. What went wrong is kept with the session, in `errors.log`.
- Tables that fit the window, code that breaks after a word, one line for each helper, and a waiting time that is always in view.

## 0.1.0 (2026-12-26)

The first version.

- A home screen with eleven living pictures that answer the mouse, in pixels where the terminal can show them and in characters elsewhere. `/theme` tries and keeps them, dark, light or as the terminal, filling the window or in a frame.
- Sessions as a tree of steps, each with the conversation and every file as it was. Going back, branching, and copying a result into the project only after a review.
- Commits, new branches and tags of the agent can come along when you apply, with a page that lists them, and `/unapply` takes them back.
- A sandbox for all commands, without network unless you agree.
- The agent can keep programs running, such as a development server, while it works. They see its changes, each lane of a race has its own, and `/jobs` lists them, opens them in your browser and stops them.
- Races of several attempts with a check that decides, automatic checks, and bisect.
- Anthropic, OpenAI, OpenRouter, DeepSeek, Google Gemini, Groq, Ollama, and any server with one of their formats.
- `/connect`, `/model` and `rewind connect`: sign in with ChatGPT or OpenRouter, add keys for 18 providers, and use models on this machine, with what each costs and does with your content.
- Skills, commands, subagents, hooks and instructions, also those for Claude Code, Codex and OpenCode. MCP servers.
- Plugins and marketplaces, and MCP servers from the official registry or from the settings of other agents. Each shows what it would run before you agree.
- Workflows: scripts that direct many agents, in the format of Claude Code's, with a plan beforehand and a way to go on after a stop. `review`, `migrate` and `research` come with it.
- The crew, `alt+c`: every agent at work with its time, tokens and conversation, to steer, stop or start over.
- Guests: Claude Code, Codex, Antigravity, OpenCode and Qoder can do the work in the sandbox, as their own programs. Not tried with the real programs yet.
- Seven companions, each with sixteen things it does while the agent works: `/buddy` chooses with a look at each, `/pet` pats it.
- `/status`, `/rewind`, `/find` and `/history`, and the names people know from other agents, such as `/clear` and `/resume`.
- Keys of your own, a bell and desktop message that `notify` controls, the time beside each prompt, and ignored files with `@`.
- `rewind setup`, `rewind keys`, `rewind doctor`, completions for shells and a manual page.
- `rewind run` for scripts, with JSON events and exit codes. It can go on in an earlier session.
- A session remembers its model, can be looked at without any, and stays with its project when the folder is moved.
