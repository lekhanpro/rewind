<p align="center"><a href="https://lekhanpro.github.io/rewind/"><img src="docs/hero.webp" alt="Rewind: Let it try. Take it back. Koi swim behind the words" width="100%"></a></p>

<p align="center"><b>Rewind is a coding agent for the Linux terminal that keeps every step.</b><br>
It works on a copy of your project. Go back to any moment, files and conversation together,<br>
and let the result into your folder when you like it.</p>

<p align="center">
<a href="https://lekhanpro.github.io/rewind/"><b>See the page</b></a> &nbsp;·&nbsp;
<a href="#install">Install</a> &nbsp;·&nbsp;
<a href="#two-minutes">Try it in two minutes</a> &nbsp;·&nbsp;
<a href="docs/modes.md">Modes and teams</a> &nbsp;·&nbsp;
<a href="CHANGELOG.md">What is new in 0.3</a>
</p>

![Rewind at work: a task goes wrong, the tape goes back to the start, three lanes race, and the winner is applied](docs/film.webp)

<p align="center"><sub>One real session with the scripted model that comes with it, waits sped up.</sub></p>

## What it does that others do not

| | |
|---|---|
| **Going back is exact** | Every step is a layer of files, so it does not matter whether an edit tool, a formatter, `sed` or a build script changed them. Ignored files and permissions come back too. [Measured](bench/undo/README.md). |
| **Nothing touches your folder** | Commands run in a sandbox on a copy. You look at the result once, at the end, instead of at a question for every command. `/apply` copies it, `/unapply` takes it back. |
| **Races** | `/race 3 make test` tries the same prompt three times at once. Your command decides, and the smallest change that passes wins. |
| **It goes on when a limit is reached** | `/fallback` names the models that take over in the middle of the work. With free models, that is the difference between waiting and working. |
| **It keeps at it** | `/goal check: make test` works, round after round, until the command succeeds or it can say why not. |

## Install

Linux on x86-64, with a kernel from 5.11 on and [bubblewrap](https://github.com/containers/bubblewrap) 0.11 or newer:

```sh
curl -fsSL https://github.com/lekhanpro/rewind/releases/latest/download/install.sh | sh
```

The [script](install.sh) compares checksums, writes only to your home folder, and never asks for sudo. `rewind update` gets the next version. Each [release](https://github.com/lekhanpro/rewind/releases) also has a `.deb` and an archive. If something is missing, such as a new enough bubblewrap on Ubuntu 24.04, `rewind setup` says how to get it.

<details><summary>Build it, or remove it</summary>

With Rust 1.90 or newer, a C compiler and some minutes, also on ARM:

```sh
cargo install --locked --git https://github.com/lekhanpro/rewind rewind
```

There are also a [PKGBUILD](packaging/PKGBUILD) for Arch and a [Nix flake](packaging/flake.nix).

To remove what the script installed. Sessions, settings and keys stay until you delete them:

```sh
curl -fsSL https://github.com/lekhanpro/rewind/releases/latest/download/install.sh | sh -s -- --uninstall
```
</details>

## Two minutes

```sh
rewind demo
```

This needs no key. A scripted model works on a small project with a bug, with real tools in a real sandbox.

1. Type `Fix the failing tests` and watch it work. This first attempt goes wrong on purpose, and it says so at the end.
2. Press the left arrow. The dots below open into the tape, with a mark for every step. Go left to the first red mark, where the tests failed, press Enter, and ask the same again. Files and conversation are as they were then, and this time it gets it right. The first attempt is kept as a branch.
3. Go back to the start the same way, type `/race 3 python3 -m unittest`, then the prompt once more. Three attempts run at once, each on its own copy.
4. Type `/apply`. You see every change first, and only then are the files copied.

Then with your own project:

```sh
cd my-project
rewind            # the first time, it shows where a model can come from
```

`/` lists all commands, `@` finds files, `!` runs a command of yours as a step. `rewind -c` goes on where you stopped.

## As much freedom as you give it

| shift+tab | What happens |
|---|---|
| **ask first** | It works on a copy, and `/apply` copies the result after you have seen it |
| **accept edits** | Finished work arrives when a turn ends, unless a test failed or a file deserves a look |
| **auto** | A second look also answers questions about the network, and asks you when in doubt |
| **plan** | It reads and writes a plan. Enter builds it |

[Modes and teams](docs/modes.md) says what is never done without you.

## A team with characters

![Mochi, Biscuit and Tako stand side by side, each leading helpers, with the list of all agents below](docs/team.webp)

`/team add accounts with a login page` lets your companions lead. Each takes a part of the work with files of its own, starts helpers and reports, and somebody who wrote none of it checks the result. `alt+c` shows all of them at work, and `@Mochi keep the old names` speaks to one.

## As much effort as you want

![The effort bar goes from low to max, where rings of light run through a band of violet pixels](docs/effort.webp)

`/effort` is a bar to slide along. `/model` shows what each model costs and how much it can hold, `/fallback` who goes on after a limit, and `/cost` and `/context` where the tokens went.

## Everything else

**Work that runs by itself.** Helpers and [workflows](docs/teams.md) that direct many agents, with a plan first, and `alt+c` for the crew: each with its time and tokens, to read along, steer or stop. `/loop 10m check the build` repeats a prompt. Programs keep running in `/jobs`, and those that ask for input get a terminal that you can take over.

**Knowing the code.** Definitions, uses and types from the language servers you have, a map of the code without any, problems reported right after the edit that caused them, and web search with your own key.

**Reviewing.** `/diff` and `/apply` with search, folding, and comments on lines that go to the agent as one prompt. `/bisect make test` finds the step that broke something.

**What you already have.** Skills, commands, subagents, hooks, plugins and instructions written for Claude Code, Codex and OpenCode [mostly work as they are](docs/extending.md), and so do MCP servers. `rewind sessions --from claude` goes on from a conversation you began there. Claude Code, Codex and others can also work inside as [guests](docs/teams.md#guests).

**Scripts and editors.** `rewind run "..." --race 3 --check "make test" --apply`, with JSON events, a spending limit and answers in a JSON schema, and `rewind acp` for [editors](docs/editors.md).

**And it is nice to be in.** Eleven living home screens that answer the mouse (`/theme`), and seven companions with a trick each (`/pets`).

![Hue the chameleon, Mochi the cat, Biscuit the dog, Pip the penguin, Tako the octopus, Axo the axolotl and Boo the ghost](docs/pets.webp)

> [!NOTE]
> This is a young program. It has over 1,500 tests, and has done small tasks with real models of Groq and Z.ai. Signing in with ChatGPT, guests, and most other providers were only tried with stand-ins so far. If something goes wrong for you, [please say so](https://github.com/lekhanpro/rewind/issues).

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

More: `rewind --help`, `rewind man`, [extending it](docs/extending.md), [MCP servers](docs/extending.md#mcp-servers), [use in editors](docs/editors.md).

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

## License

[Apache-2.0](LICENSE). [NOTICE](NOTICE) names the painters and the fonts behind the home screen. To take part, see [CONTRIBUTING.md](CONTRIBUTING.md).
