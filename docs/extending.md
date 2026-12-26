# Extending Rewind

Rewind reads skills, slash commands, instructions, subagents and hooks from files. Most files written for Claude Code, Codex and OpenCode work as they are. The code is in `crates/ext`.

## Where files go

Your own files come first in each list, then the project's. Files are also found in the folders between the project and the top of its git repository, except hooks, which are read from the project folder only.

| What | Yours | The project's |
|---|---|---|
| Skills | `~/.config/rewind/skills`, `~/.agents/skills`, `~/.claude/skills` | `.rewind/skills`, `.agents/skills`, `.claude/skills`, `.opencode/skills`, `.dsh/skills` |
| Commands | `~/.config/rewind/commands`, `~/.claude/commands`, `~/.config/opencode/commands`, `~/.codex/prompts` | `.rewind/commands`, `.claude/commands`, `.opencode/commands` |
| Subagents | `~/.config/rewind/agents`, `~/.claude/agents`, `~/.config/opencode/agents` | `.rewind/agents`, `.claude/agents`, `.opencode/agents` |
| Instructions | `~/.config/rewind/AGENTS.md`, else `~/.claude/CLAUDE.md`, else `~/.codex/AGENTS.md` | `AGENTS.md`, `CLAUDE.md` and others, see below |
| Hooks | `~/.config/rewind/hooks.json`, `~/.claude/settings.json`, `~/.codex/hooks.json` | `.rewind/hooks.json`, `.claude/settings.json`, `.claude/settings.local.json`, `.codex/hooks.json` |

`XDG_CONFIG_HOME` and `XDG_DATA_HOME` are respected for Rewind's own folders.

When two files have the same name, yours keeps it and the project's becomes `project:name`. A file named like a built-in command, such as `apply`, becomes `user:apply` or `project:apply`. A skill wins over a command.

Files are read from your real folder. What the model writes there in a step counts after you apply it.

## Skills

A skill is a folder with a `SKILL.md`:

```markdown
---
name: release
description: Cut a release. Use when the user asks to publish a version.
argument-hint: <version>
---
Follow `checklist.md` in this folder for version $1.
```

The model sees names and descriptions, and reads the text and the other files of the folder when it needs them. You can start one by typing `/release 1.2`.

| Setting | Meaning |
|---|---|
| `name` | Defaults to the folder's name. Spaces become dashes. |
| `description`, `when_to_use` | What the model chooses by. Defaults to the first line of the text. |
| `argument-hint`, `arguments` | The hint shown while typing, and names for the arguments |
| `disable-model-invocation: true` | Only you can start it |
| `user-invocable: false` | Only the model can |
| `model`, `effort`, `agent` | Passed on to the engine as wishes |
| `allowed-tools` | Tools that need no question while the skill is at work, see below |

Other settings, `hooks` among them, have no effect.

**`allowed-tools`** takes the rules of Claude Code, with spaces or commas between them. It takes no tool away. Commands and files need no leave in Rewind, as they stay in the sandbox, so only these rules make a difference:

| Rule | Allows |
|---|---|
| `WebFetch`, `WebFetch(domain:docs.rs)`, `WebFetch(domain:*.docs.rs)` | Reading pages of any host, of this one, or of those below it. An address on your own machine or network must be named. |
| `WebSearch` | Searching the web |
| `mcp__github`, `mcp__github__*`, `mcp__github__list_issues` | All tools of that MCP server, or one |

It counts from when the skill is used until the turn is over, and not for helpers. A command that wants the network asks as always, whatever the rule for `Bash` says.

## Commands

A command is one markdown file. `commands/fix.md` is `/fix`, and `commands/db/reset.md` is `/db:reset` (`/db/reset` in OpenCode's folders). The settings are those of skills, without `name`.

| In the text | Becomes |
|---|---|
| `$ARGUMENTS` | Everything typed after the name |
| `$1`, `$2` | The first and second argument. Quotes group words. The highest number takes the rest of the line, and a missing one is empty. |
| `$ARGUMENTS[0]` | The first argument |
| `$name` | An argument named in `arguments` |
| `${REWIND_SKILL_DIR}`, `${REWIND_PROJECT_DIR}` | Folders. The names that start with `CLAUDE_` work too. |
| `\$1` | `$1` as written |

**In `.claude` folders the numbers start at 0**, as they do in Claude Code: `$0` is the first argument, and a missing one stays as written. If a text uses none of these, the arguments are added at its end.

**Lines for the shell.** In commands and skills, `` !`git status` `` and blocks that begin with `` ```! `` are run before the model reads the text, and what they print takes their place. At most 20 are run in one text, each with the usual time limit, and 10,000 bytes of each output are kept. They run in the sandbox without network, on the files of the step you are at, and what they change is thrown away. If one fails, the text says so and the model decides.

You are asked first, see [Trust](#trust). Without a yes, and in a script where nobody has agreed before, the text asks the model to run the lines itself. That also happens with the skills that a subagent starts with.

## Repeating a prompt

`/loop 10m check the build` sends a prompt now and then every 10 minutes, for as long as the session is open. The time is a number with `s`, `m`, `h` or `d`, such as `90s` or `1h30m`, up to a week. The prompt can also be a skill, a command from a file, or `/plan`.

- **When.** The time counts from the start of a round. A round that takes longer leaves a whole interval before the next. While anything of yours is at work, also what you have queued, the next round waits until that is done.
- **Where.** Each round goes on from where the last work ended. If you went back in between and asked something there, that is the place.
- **The end.** After 24 rounds, or as many as you say: `/loop 50 10m check the build`, up to 1,000. Before that with `/loop off`, with esc while nothing runs, when you stop a round, and after three rounds in a row that broke off.

`/loop` alone shows what is on. There can be one at a time, and a session that you open again has none. Questions of the agent wait for you as always, so a round that asks holds up the next. There is no `/loop` in editors, since they only show what belongs to a prompt.

## Programs that keep running

With its tool `job` the agent starts a program that runs on while it works, such as a development server or a long build. It hears at its next turn when one has ended by itself. With `tell`, a regular expression, it also hears of lines that match, at most the 10 newest at once.

With `wake` it does not have to look again and again: it finishes its answer, and when such a line comes or the program ends, a turn begins by itself, where the last work with that program ended. That happens once for each time it asks. It waits until nothing of yours is at work, and never comes after you have stopped the agent. Going on from a step before the program was started ends the program, as always. Editors and `rewind run` have no `wake`, since nobody would see that turn.

## Instructions

In each folder Rewind reads `AGENTS.override.md` or else `AGENTS.md`, then `CLAUDE.md` or else `.claude/CLAUDE.md`, then `AGENTS.local.md` and `CLAUDE.local.md`. A file that says the same as another, or is a link to it, counts once.

- Files from the top of the repository down to the project are there from the start, the nearest last.
- Files in deeper folders are added when the model first works on a file below them.
- `.claude/rules/*.md` are read as well. One with `paths` in its header is added when a matching file is touched.
- `@docs/style.md` adds that file, up to 4 levels deep and 30 files. A project's file can only add files inside the project. An `@` inside code does nothing.
- HTML comments that begin a line are removed.
- All starting files together get 32,000 bytes and what one touched file adds gets 16,000. The nearest files get room first.

## Memory

Short notes that every session in a project starts with. They are kept in `~/.local/share/rewind/memory`, never in the project, as a markdown list you can edit. There can be 100 notes of up to 500 characters; when they exceed 12,000 bytes, the newest are used.

## Subagents

```markdown
---
name: reviewer
description: Reviews a change for bugs. Use after larger edits.
tools: Read, Grep, Glob
model: inherit
maxTurns: 20
---
You review code. List findings by severity.
```

`name` defaults to the file's name; a file without a `description` is ignored. `disallowedTools`, `skills`, `effort`, `permissionMode: plan` and OpenCode's `steps`, `permissions`, `permission` and `tools` maps are read too. These settings can only take tools away. A rule that cannot be followed exactly, such as "no edits below `src`", is read in the stricter way: no edits. The exception is a pattern on an allowed tool: `Bash(git *)` allows all of Bash, in the sandbox.

## Hooks

Hooks are your own programs, run at certain moments:

```json
{
  "hooks": {
    "after_tool": [
      {
        "matcher": "Edit|Write",
        "hooks": [{"type": "command", "command": "jq -r .tool_input.file_path | xargs prettier --write", "timeout": 20}]
      }
    ],
    "finish": [
      {"hooks": [{"type": "command", "command": "notify-send 'Rewind is done'"}]}
    ]
  }
}
```

| Event | Also called | Exit code 2 |
|---|---|---|
| `prompt` | `UserPromptSubmit` | The prompt is not sent |
| `before_tool` | `PreToolUse` | The tool does not run, and the model reads why |
| `after_tool` | `PostToolUse` and `PostToolUseFailure` together | The model reads the message |
| `after_step` | none | The model reads the message |
| `finish` | `Stop` | The model goes on working, with the message |
| `agent_finish` | `SubagentStop` | The helper goes on working, with the message |
| `before_compact` | `PreCompact` | Older steps are not summarised |
| `session_start` | `SessionStart` | Nothing; you see the message |
| `session_end` | `SessionEnd` | Nothing |
| `notification` | `Notification` | Nothing |

Other events are ignored.

- **`session_start`** runs when a session is opened. If you have to agree to one of its hooks first, all of them wait for your first prompt. What it prints goes into the instructions of the model, in every branch of the session. `source` is `startup`, or `resume` for an earlier session. `initialUserMessage`, `sessionTitle`, `watchPaths` and `reloadSkills` have no effect; skills are read again with every prompt anyway.
- **`session_end`** has 1.5 seconds, or the hook's own `timeout` up to 60. `reason` is `prompt_input_exit` when you leave while nothing runs, else `other`.
- **`before_compact`** adds what it prints to the instructions for the summary. `trigger` is `manual` or `auto`. When it refuses one that comes by itself, it is not asked again in the same run, and old results are cut instead if there is no room.
- **`notification`** has `permission_prompt`, when a question has waited for 6 seconds, and `idle_prompt`, when nothing was sent for 60 seconds after the agent was done. The engine does not see that you type. Exit codes and output are ignored.
- **`agent_finish`** is for helpers and the agents of workflows. `agent_type` is `Explore` for an explorer, `general-purpose` for a worker, and else the agent's name. A hook can send one back three times. It is not run for guests such as Claude Code, and neither is `finish`.

**Where they run.** Hooks for tools and steps run in the sandbox, on the files of the current step, without network access. A formatter therefore changes the step, and you can undo it. Your home folder is mostly hidden there. All others run outside, on your real folder and with your rights. Set `"sandbox": true` or `false` on a hook to change this. This is the one difference to know about when you bring hooks from another tool.

**Input.** JSON on stdin with the fields of Claude Code: `session_id`, `cwd`, `hook_event_name`, `model`, `permission_mode`, and as they apply `tool_name`, `tool_input`, `tool_use_id`, `tool_response`, `error`, `prompt`, `last_assistant_message`, `stop_hook_active`, `source`, `reason`, `trigger`, `custom_instructions`, `message`, `title`, `notification_type`, `agent_id` and `agent_type`. `transcript_path` is always null. Tools have the names of Claude Code, such as `Bash` with `command` and `Edit` with `file_path`, `old_string`, `new_string`. `after_step` has `step`, `title` and `changes`. In the sandbox, long texts are cut so that the input stays under about 100 KB.

**Answer.** Exit code 0 means go on, and 2 refuses, with the reason on stderr. Any other code, a timeout or a program that does not start is shown to you and stops nothing, unless the hook has `"onFailure": "block"` and guards a prompt or tool. With exit code 0, a JSON object on stdout can hold `decision` and `reason`, `continue` and `stopReason`, `systemMessage`, and in `hookSpecificOutput` the fields `permissionDecision` (`deny` or `ask`), `permissionDecisionReason`, `updatedInput` and `additionalContext`. `allow` has no effect: a hook cannot answer a question that is yours, or give a command network access. Plain output of a `prompt` hook is added to the prompt.

**Matching.** `matcher` holds tool names separated by `|` or `,`, or for the moments of a session the `source`, `reason`, `trigger`, `notification_type` or `agent_type`. For `prompt`, `after_step` and `finish` it has no meaning. With any other character in it, it is a regular expression that may match anywhere in the name; lookahead is not supported. `"if": "Bash(git *)"` narrows it by command or path.

**Other settings.** `timeout` is in seconds: 600 by default, 30 for `prompt`, 1.5 for `session_end`, 3600 at most. `args` runs the program without a shell. Nothing waits for a hook with `"async": true`, except in the sandbox. All hooks that match run at the same time. Outside the sandbox, a hook gets a short list of environment variables, without API keys. The types `http`, `mcp_tool`, `prompt` and `agent` are not supported.

## Plugins

A plugin is a folder or git repository with any of the above, MCP servers and workflows. Rewind reads its own `.rewind-plugin/plugin.json` and the formats of Claude Code, Codex and OpenCode, as far as they are plain files.

```
rewind plugin add owner/repo          # or ./folder, a git address, plugin@marketplace
rewind plugin show owner/repo         # everything it brings and would run, without adding it
rewind plugin list
rewind plugin update [name]           # shows what is different first
rewind plugin off name                # and on, remove
rewind plugin market add owner/repo   # a list of plugins; then: rewind plugin search words
```

`/plugins` does the same in a session, and what changes there counts from your next prompt. Everything of a plugin has its name in front: `/audit:check`, the agent `audit:reader`, the workflow `audit:sweep`.

Before a plugin is switched on you see all of it. Its hooks are one question and each of its servers is one, and the answer is no until you say yes. They go off again when any file of the plugin changes. In a script, `--yes` agrees to the plugin, `--hooks` to its hooks and `--server name` to a server.

## MCP servers

```
rewind mcp                            # how they are doing; asks about new ones
rewind mcp add name <address or command>
rewind mcp search words               # the official registry; then: rewind mcp get <full name>
rewind mcp import [name]              # from the settings of Claude Code, Codex, OpenCode, VS Code, Copilot and Cursor
rewind mcp login name                 # signs in with your browser; logout ends it
rewind mcp key NAME                   # keeps a value that a server needs
rewind mcp remove name
```

`/mcp` does the same in a session, and a server that is added, signed in to or switched off there needs no restart. Secrets and logins are kept with your keys, never in `config.toml`.

**Many tools.** Every tool is described to the model in every request. When the descriptions of all servers together take more than 5 percent of the context, the model gets a list of the names with a few words on each, and one tool, `load_tools`, that adds or searches for tools. What it adds stays for the rest of the conversation. Adding changes the start of the request, so the provider reads the conversation anew once instead of taking it from its cache. `mcp_percent` under `[tools]` in the config sets the limit: 0 for always, 100 for never. Tools are still asked about when they are used.

If a server's command has a key in it, Rewind takes the key out before it shows or saves anything, and warns when the server gets it on its command line, where other users of the computer can read it. Your shell keeps what you type in its history, though. To avoid that, write `'${NAME}'` in its place, in single quotes, and give the value with `rewind mcp key NAME`.

## Trust

A project can come from anyone, so:

- Its skills, commands, agents and instructions are only text for the model. Nothing in them runs before you agree.
- The lines for the shell in its skills and commands, and their `allowed-tools`, count only after you agree. You see the lines as they are written, before arguments are put in, and are asked again when they, the tools or a project file that they name change. Those in `~/.config/rewind` are trusted, and those for other agents in your home folder and in plugins are asked about once.
- Its hooks run only after you agree, also those for the sandbox. You see the exact command, where it is written and which project files it names.
- Your answer is kept by a fingerprint of the project's folder, the hook and the content of those files, in `~/.local/share/rewind/trust.json`. Any change but that of a timeout means a new question.
- Hooks in `~/.config/rewind/hooks.json` are trusted, unless they run a project's file outside the sandbox. Those written for Claude Code or Codex in your home folder are asked about once.
- Links in a project that lead out of it are not followed. Links in your own folders are.
- Pipes, devices, binary files and very large files are skipped or cut. Control characters and invisible characters are removed.

What this does not cover: only files that a command names are part of the fingerprint, not files that those load in turn. Text from a project can still try to talk the model into something; the sandbox and your review before applying are what limit it. A hook outside the sandbox that runs a build tool, such as `cargo test`, runs the project's code with your rights.

## Checks and formatters

Rewind guesses a check command from the files at the top of a project: a `check` or `test` target in a justfile or makefile first, then what is usual for Rust, Go, Node, Deno, Python, Java, Elixir, Dart, Swift, Zig, OCaml, Haskell, Ruby, PHP, CMake and .NET. If there is none, it looks one folder down. It also finds formatters that the project is set up for. These commands come from the project, so they belong in the sandbox.

## Finding the way in the code

The model has one tool, `code`, that knows the project as the current step has it, with changes you have not applied.

| Asks for | Answer |
|---|---|
| `map` | Files with what they define at the top level, those first that the others refer to most, in about 1,500 tokens. With `path` one folder, or everything in one file. |
| `definition`, `uses`, `hover` | Where a symbol is defined, who uses it, what it is |
| `symbols` | What one file contains, or everything in the project with a name like this |

`map` needs nothing installed. It looks for the usual beginnings of definitions, such as `fn`, `class` or `export function`, in Rust, Python, JavaScript, TypeScript, Go, Java, Kotlin, C#, Scala, Swift, Dart, PHP, Ruby, Elixir, Lua, Zig, C and C++. That is a good guess and no more: a function that a macro makes is not in it.

The other four are only offered when a language server for the project's language is installed. They are the same servers that look for problems after a step (rust-analyzer, vtsls, typescript-language-server, basedpyright, pyright, gopls, clangd, zls and others), in the same sandbox without network. One starts with the first question, which can take up to a minute in a large project; if it is not ready then, the model is told to use `grep` meanwhile. `skip` under `[diagnostics]` in the config leaves one alone, and `enabled = false` leaves only the map. Files outside the project, such as those of a library, are named and not read.

## For the engine

```rust
let ext = Ext::load(Places::from_env(&project)?); // blocking; a few milliseconds
let trust = Trust::open(&ext.places);

ext.actions();                         // for Event::Actions
ext.prompt("fix").unwrap().expand(args)?; // for Command::Action
ext.rules.text();                      // system prompt
Memory::open(&ext.places).text()?;     // system prompt
ext.skills_note(8_000);                // system prompt, together with ext.skill_tool()
ext.call_skill(&args)?;                // when the model calls that tool
ext.rules.nearer(&ext.places, path, &mut seen); // after a tool touched a file

for approval in ext.hooks.pending(&ext.places, &trust) {
    // Show all of it, then trust.record(&approval, yes)?;
}
let verdict = ext.hooks.run(&moment, &session, &ext.places, &trust, Some((&files, layer)), &cancel).await;
```

- Send `AfterStep` before the layer is committed, so that a hook's changes belong to the step.
- Check `verdict.args` like arguments from the model.
- Limit how often `verdict.go_on` may continue a run, and set `again` in `Moment::Finish` after the first time.
- `Agent::allows` only takes tools away. Never give an agent a tool its parent does not have.
- Run `Detected` commands through `Files::exec` only.
- Pass `ext.expose()` to the sandbox if the model should be able to run scripts of your own skills.
