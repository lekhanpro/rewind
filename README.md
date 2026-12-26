# Rewind

A coding agent for the Linux terminal. It works on a copy of your project, keeps every step, and lets you go back to any of them, files and conversation together. Your folder changes only when you say so.

![Rewind at work: a task goes wrong, the tape goes back to the start, three lanes race, and the winner is applied](docs/film.webp)

One real session with the scripted model that comes with it, waits sped up. The pond is one of eleven living home screens, and `/theme` shows the others. **[See them live](https://lekhanpro.github.io/rewind/).**

> **Early version.** It works, and it is tested, but only with scripted models and stand-in accounts, and it has had few users.

## Install

You need Linux 5.11 or newer and [bubblewrap](https://github.com/containers/bubblewrap) 0.11 or newer. Ubuntu 24.04 ships an older one; `rewind setup` then shows how to get a newer one, as it does for every other problem of this kind.

```sh
curl -fsSL https://github.com/lekhanpro/rewind/releases/latest/download/install.sh | sh
```

The [script](install.sh) compares checksums, writes only to your home folder, and never asks for sudo. `rewind update` gets the next version, and `sh install.sh --uninstall` takes everything out again. Each [release](https://github.com/lekhanpro/rewind/releases) also has a `.deb` and an archive. They are for x86-64; on ARM, build it.

To build it, you need Rust 1.90 or newer, a C compiler and some minutes:

```sh
cargo install --locked --git https://github.com/lekhanpro/rewind rewind
```

There are also a [PKGBUILD](packaging/PKGBUILD) for Arch and a [Nix flake](packaging/flake.nix).

## Two minutes

```sh
rewind demo
```

This needs no key. A scripted model works on a small project with a bug, with real tools in a real sandbox.

1. Type `Fix the failing tests` and watch it work. Nothing in the project's folder changes. This first attempt goes wrong on purpose, and the model says so at the end.
2. Press the left arrow while the input line is empty. The line of dots below it opens into the tape: a ruler with a mark for every step. Go left to a step before the edit, press Enter, and ask the same again. The files and the conversation are as they were then, so this time it gets it right. The first attempt is kept as a branch.
3. Type `/race 3 python3 -m unittest`, then the same prompt. Three attempts run at once, each on its own copy, and the check decides which of them passed.
4. Type `/apply`. You see every change first, and only then are the files copied. `/unapply` puts the old ones back.

Then with your own project:

```sh
rewind setup      # the sandbox, a key, a model; a few questions
cd my-project
rewind
```

`/` lists all commands, `@` finds files, `!` runs a command of yours as a step. `/pets` shows who can keep you company, each with a trick of its own: a chameleon, a cat, a dog, a penguin, an octopus, an axolotl or a ghost.

`/btw <question>` asks something on the side, also while the agent works. The answer comes from the conversation so far, without any tools, on a page of its own. It does not become part of the conversation, but its tokens count in `/cost`.

`rewind -c` goes on where you stopped, with the same model, and `rewind sessions` lists what there is. Sessions stay with their project when you move or rename its folder.

`/rename` gives a session a name of your own. Sessions keep every file as it was, so they can grow: the lists say how much room each takes. ctrl+x in `/sessions` or `rewind sessions --delete <id>` deletes one for good, and `rewind sessions --clean` shows those that nobody used for 30 days and deletes them after a yes. A session that is open somewhere stays, and so does one whose apply was cut off, until its files are put back.

`rewind sessions --from claude` and `--from codex` list what Claude Code or Codex talked about in this project, and with `--import <id>` a new session goes on from there. Prompts and answers come along as text, without calls of tools, their results or hidden reasoning. Rewind only reads those transcripts, and only when you name the agent. When you go on, the conversation goes to the company of your model.

## Why

- **Going back is exact.** Every step is a layer of files, so it does not matter whether an edit tool, a formatter, `sed` or a build script changed them. Ignored files and permissions come back too. [The benchmark](bench/undo/README.md) says what was measured and what was not.
- **Nothing touches your folder until you say so.** The agent can run commands freely because they cannot do harm there. You look at the result once, at the end, instead of at a question for every command.
- **Races.** Several attempts at the same task, with a command of yours as the judge. Works in scripts too:

  ```sh
  rewind run "make the parser accept trailing commas" --race 3 --check "make test" --apply
  ```

- **Goals.** `/goal check: make test` sends the agent back to work until that command succeeds, for 10 rounds at most; `/goal 20 check: make test` allows 20. With `/goal <text>` the agent has to show itself that it is there. It also stops when the same goes wrong three times in a row, on an error, and with esc, and says why. `/goal` shows how it stands, `/goal off` ends it.
- **Bisect.** `/bisect make test` finds the step that broke something, without a commit for each.
- **Many agents, one screen.** A [workflow](docs/teams.md) is a script that directs many agents, in the format of Claude Code's. You see the plan before it starts. `alt+c` opens the crew: every agent with its time and tokens, where you can read along, steer one, stop it or start it over.
- **Your other agents work here too.** Claude Code, Codex, Antigravity, OpenCode and Qoder can do the work [as guests](docs/teams.md#guests): their own programs, with your own sign-in, in Rewind's sandbox, so what they change can be rewound. Not tried with the real programs yet.
- **It fits in.** Skills, commands, subagents, hooks and instructions written for Claude Code, Codex and OpenCode [mostly work as they are](docs/extending.md), and so do MCP servers. `/plugins` and `/mcp` add more, and show what each would run before you agree.

## Compared with others

What their own documentation says, read on 25 December 2026. We have not tested them, they change quickly, and each does many things that Rewind does not.

| | Rewind | Claude Code | Codex CLI | OpenCode | Gemini CLI |
|---|---|---|---|---|---|
| Where the agent works | on layers above your folder | in your folder | in your folder | in your folder | in your folder |
| Going back restores | all files, whatever changed them | files changed by its edit tools; one that "only Bash commands changed isn't tracked" [1] | not described; it advises "Git checkpoints before and after a task" [2] | file changes, by snapshots; without ignored files and new files over 2 MiB, and only in a Git repository [3] | `/rewind`: changes by edit tools. `/restore`: the whole project, off by default [4] |
| Sandbox for commands | always on | "off until you turn it on" [5] | on by default [6] | none described; commands have "the host user's filesystem, process, and network authority" [7] | to be switched on [8] |
| Systems | Linux | macOS, Windows, Linux [9] | macOS, Windows, Linux [2] | macOS, Windows, Linux [10] | not looked up |
| Use a subscription instead of a key | ChatGPT | yes [9] | yes [2] | not looked up | not looked up |

Sources: [1](https://code.claude.com/docs/en/checkpointing) [2](https://learn.chatgpt.com/docs/codex/cli) [3](https://opencode.ai/docs/snapshots/) [4](https://geminicli.com/docs/cli/rewind/), [checkpointing](https://geminicli.com/docs/cli/checkpointing/) [5](https://code.claude.com/docs/en/sandboxing) [6](https://learn.chatgpt.com/docs/sandboxing) [7](https://opencode.ai/docs/permissions/) [8](https://geminicli.com/docs/cli/sandbox/) [9](https://code.claude.com/docs/en/setup) [10](https://opencode.ai/docs/). Something wrong or out of date? Please open an issue.

There are [no scores for how well it solves tasks](bench/README.md) yet, because we have not run any with a real model.

## Limits

- Linux only, and inside WSL 2. In a container it needs extra rights, see `rewind doctor`.
- Going back restores files, not the world: a request that was sent, a changed database or a pushed commit stays as it is.
- Applying leaves out ignored files and links that lead out of the project, and lists what it left out.
- Commits of the agent are listed when you apply, and come into your repository when you agree, with their author and message. Your branch only moves forward: when you have committed, switched or staged something since the agent began with git, the files come alone and Rewind says what to do. New branches and tags are offered. Hooks, settings, remotes, stashes and other branches never come, and neither do commits of helpers and workflow agents, only their files. The commits are not signed, as the agent cannot reach your key.
- Programs that the agent keeps running, such as a development server (`/jobs`), have no internet, not even when you allow the network for commands. What they write themselves is thrown away when they stop, and they start again after an apply.
- A program that the agent works in a terminal sees the files as they were when it began. What it changes comes to the agent when it has ended, without what git ignores, such as `node_modules`. Applying ends it. It also ends after half an hour in which nobody types, and after four hours.
- Layers need a local disk with ext4, btrfs, xfs or the like. Network drives do not work.
- Sessions keep every version of every changed file, in `~/.local/share/rewind`. Big build folders take space there.
- You need an account or key from a provider, or a local model with enough context.

## Models

`rewind connect` shows what is connected and what could be, and `/connect` and `/model` do the same inside a session:

- **On this machine**: Ollama, LM Studio, llama.cpp, vLLM, SGLang, Jan and Docker Model Runner are found by themselves.
- **Signing in**: OpenRouter, which has free models with daily limits, and ChatGPT, which uses your plan.
- **A key**: Anthropic, OpenAI, Google Gemini, Groq, Mistral, xAI, Z.ai, DeepSeek and others. Each says what it costs and what the company does with your content.
- **Your own server**, by its address.

Another model goes on with the same conversation. A Claude or Google account cannot be used this way, as those companies do not allow it. If you have their own program installed, [it can work as a guest](docs/teams.md#guests).

Free offers have tight limits. `/fallback` names the models that go on when one is reached, so the work does not stop; the conversation then goes to their company as well. It is off until you choose somebody.

`/helpers` chooses a cheaper model for the helpers that the model sends to look around or to do a part of the work, and `/helpers off` gives them the same one as yours again. A helper of your own whose file names a model keeps that. The setting is `helper_model` in your config, and `/fallback` works for it as for any other model.

`rewind setup` asks for all of this. By hand: name a model as `provider/model`, with `--model` or in the config, and give its key by variable or with `rewind keys add <provider>`.

| Provider | Name | Key |
|---|---|---|
| Anthropic | `anthropic/` | `ANTHROPIC_API_KEY` |
| OpenAI | `openai/` | `OPENAI_API_KEY` |
| OpenRouter | `openrouter/` | `OPENROUTER_API_KEY` |
| DeepSeek | `deepseek/` | `DEEPSEEK_API_KEY` |
| Google Gemini | `gemini/` | `GEMINI_API_KEY` |
| Groq | `groq/` | `GROQ_API_KEY` |
| Ollama on this machine | `ollama/` | none, and nothing else to set |
| Another server with the OpenAI format | `local/` | none; its address up to `/v1` in `OPENAI_BASE_URL` |
| Any server with the OpenAI or Anthropic format | as the server calls it, with `[provider]` in the config | your choice |

With `[provider]`, everything goes to that server, and `OPENAI_BASE_URL` is not looked at. `rewind doctor` shows where requests go.

Kept keys lie in the key store of your desktop, or without one in a file that only you can read. A variable always wins.

Ollama gives models 4,096 tokens of context on machines with less than 24 GiB of video memory, which is too little for any coding agent. [Its documentation](https://docs.ollama.com/context-length) advises at least 64,000 for this: `OLLAMA_CONTEXT_LENGTH=64000 ollama serve`.

## Searching the web

The agent can read a page when it knows the address. To let it search as well, connect a service of your own. You are asked before the first search of a session, and `--allow-network` agrees beforehand.

- **Tavily**: `rewind keys add tavily`, or the key in `TAVILY_API_KEY`. [1,000 searches a month are free](https://docs.tavily.com/documentation/api-credits), without a card. [Its terms](https://www.tavily.com/terms) let it use what is searched for to improve its products.
- **Your own SearXNG**: `address` under `[search]` in the config. It has to give out JSON, which [is off at first](https://docs.searxng.org/dev/search_api.html).

Brave, Exa, Serper and Firecrawl are left out: Rewind keeps results in the session, and their terms forbid that or do not make clear that it is allowed. An MCP server of theirs can be added with `/mcp`.

## Configuration

`rewind init-config` writes `~/.config/rewind/config.toml` with every setting explained and switched off. `[keys]` there sets your own keys, and `notify` says when it rings. A project can have a `rewind.toml`, but only with instructions, a check command and a limit of turns, because it may come from a stranger.

More: `rewind --help`, `rewind man`, [extending it](docs/extending.md), [MCP servers](docs/mcp-integration.md), [use in editors](docs/editors.md).

`rewind run` is for scripts and CI. `rewind run --session <id>` or `-c` goes on in an earlier session. `--goal "check: make test"` takes the place of the prompt and works like `/goal`; when the goal is not reached, the exit code is 1. `--json` prints every event as a line, and the exit code says whether it failed (1), was set up wrong (2), did not pass the check (3) or could not be applied (4).

`--max-cost 0.50` ends the run once its replies have cost that many dollars, helpers and summaries included. The reply that reaches the limit is still used, and what was done is kept in the session. It needs the prices of all models that may be asked, so it refuses to start with one whose price is not known, such as a local model, a guest or a plan.

`--schema answer.json` asks for an answer in the shape of that [JSON Schema](https://json-schema.org), checks it, and has it corrected up to twice. Standard output then holds only the JSON:

```sh
rewind run "which tests are slow?" --schema slow.json | jq .tests
```

## Security

Commands of the agent run in a sandbox made with bubblewrap. There they

- write to layers above your project, never to the project itself,
- see the system read-only, and an empty home folder with nothing but toolchains and caches in it,
- see neither your other files, such as `~/.ssh` and browser profiles, nor the variables that hold your keys,
- have no network, unless you agree to it: [for single hosts](docs/network.md), which you can also name in the config, or for all of it,
- have limits for processes, memory and disk.

What this does **not** cover:

- The agent can read everything in the project, and what it reads goes to the provider you chose. [Values that look like secrets](docs/secrets.md) are replaced with placeholders first: keys in formats that Rewind knows, private keys, and passwords and tokens beside a name that says so, as in most `.env` files. That finds many, not all. Whatever must not leave your computer does not belong in the project.
- MCP servers, and hooks other than those for tools and steps, are programs of yours and run outside. You are asked before one starts for the first time.
- A command that you gave the network, or a single host, can send away what it can read, which includes the project.
- What you apply is then in your folder and runs with your rights. Look at it first.
- The sandbox shares the kernel with your system. For code that is out to break in, use a virtual machine.

How to report a problem: [SECURITY.md](SECURITY.md).

## License

[Apache-2.0](LICENSE). [NOTICE](NOTICE) names the painters and the fonts behind the home screen. To take part, see [CONTRIBUTING.md](CONTRIBUTING.md).
