# Does going back restore the files?

Twelve scenarios, each with two turns. The first turn is the same everywhere and changes files by edit tool and by shell.
The second does one kind of change: the edit tools, `sed -i`, 40 generated files, `rm -rf`, renamed folders, permissions,
ignored build output, nested and empty folders, symlinks, binary files, a change the agent takes back itself, and a folder of
2000 files. Going back must undo the second turn and keep the first.

Everything in the folder is recorded before and after: every file, folder and link with its type, permissions, size and a
hash of its content or its target. One difference means "no". New modification times are reported but do not fail.
The changes themselves are compared with the same commands run without an agent, so an agent that did nothing cannot pass.

## Rewind

```sh
export CARGO_TARGET_DIR=$PWD/target/bench
cargo build --bin rewind
python3 bench/undo/undo.py rewind --bin target/bench/debug/rewind --out bench/undo/results/rewind.json
```

This runs the real program with `rewind run --json`, against a server on this machine that asks for a fixed list of tool
calls. No model and no key is involved. A separate program (`probe/`) then opens the finished session through the same
`Files` layer that Rewind uses, and looks at the files of each step.

Measured on 2026-12-25 on Linux 6.18 with bubblewrap 0.13.1, on a development build of an uncommitted tree
([table](results/rewind.md), [data](results/rewind.json)):

| | |
|---|---|
| back one turn | 12 of 12 |
| back to the start | 12 of 12 |
| the real folder is untouched until something is applied | 12 of 12 |
| a fork does not show in the other line of work | 12 of 12 |
| applying puts exactly the agent's files into the real folder | **10 of 12** |
| taking an apply back | 12 of 12 |

The two failures are real. Applying does not carry over the permissions of a folder, nor empty folders that were added or
deleted, and the plan does not say so. Applying also leaves out ignored files such as `dist/` and links that point outside
the project. That is on purpose and the plan names them, so it is a note and not a failure. Taking an apply back restores the
content but gives the files new modification times, so a build tool may rebuild them.

## Other agents: what they document

**We have not measured any of these.** The quotes are from their documentation, read on 2026-12-25. They may be out of date,
and an agent may do better or worse than its documentation says.

| agent | in its own words |
|---|---|
| [Claude Code](https://code.claude.com/docs/en/checkpointing) | "A file that only Bash commands changed isn't tracked and stays as it is. To revert it, use version control, such as Git." But also: "Once Claude has edited a file with its file editing tools in your conversation, `/rewind` undoes changes that Bash commands make to that file afterward." |
| [Gemini CLI, `/rewind`](https://geminicli.com/docs/cli/rewind/) | "Rewinding only affects file changes made by the AI’s edit tools. It does not undo manual edits you’ve made or changes triggered by the shell tool (`!`)." |
| [Gemini CLI, `/restore`](https://geminicli.com/docs/cli/checkpointing/) | "This snapshot captures the complete state of your project files at that moment." It is taken "When you approve a tool that modifies the file system (like `write_file` or `replace`)", and "The Checkpointing feature is disabled by default." |
| [OpenCode](https://opencode.ai/docs/snapshots/) | "For each model step, OpenCode attempts a snapshot immediately before the model call and another when the step reaches a recorded success or failure." Listed as not captured: "Git-ignored files" and "Individual untracked files larger than 2 MiB". "Filesystem snapshots require a Git repository." |
| [Cline](https://docs.cline.bot/core-workflows/checkpoints) | "After each tool use (file edits, commands, etc.), Cline commits the current state of your files to this shadow repo." "Checkpoints capture everything, including files not tracked by Git" |
| [Aider](https://aider.chat/docs/git.html) | "Whenever aider edits a file, it commits those changes with a descriptive commit message." "`/undo` will undo and discard the last change." The page does not say what happens to changes made by commands. |
| [Codex CLI](https://learn.chatgpt.com/docs/codex/cli) | "Create Git checkpoints before and after a task so you can revert changes." We found no command that restores files in its [command list](https://learn.chatgpt.com/docs/developer-commands?surface=cli), which does not prove that there is none. |

So changes made by shell commands are not something only Rewind can undo: OpenCode and Cline document snapshots that cover
them too. By their documentation, the gaps are elsewhere: files that only the shell changed (Claude Code, Gemini's `/rewind`),
and ignored or large new files (OpenCode).

## Measure another agent

Any agent that works in the current folder can be measured, given three shell commands: do the first turn, do the second, go
back one turn. This example treats plain Git as the way back, with a stand-in that carries out the actions itself:

```sh
do="python3 $PWD/bench/undo/pretend.py do"
python3 bench/undo/undo.py command --only chmod --only shell-sed \
  --first "$do; git add -A; git -c user.name=me -c user.email=me@localhost commit -qm turn" \
  --then "$do" --back 'git reset -q --hard; git clean -fdq'
```

Git restores the `sed` change and fails on `chmod`, because it stores only whether a file is executable.

For a real agent, `$BENCH_PROMPT_FILE` holds the request in words, `$BENCH_DIR` is the project and `$BENCH_STATE` a folder to
remember things between the commands, such as a session number. Keys are taken out of the environment unless you add
`--keep-env`. If undo exists only in the agent's interface, `--back` has to drive that interface. That is why there are no
adapters for the agents above: we have not written or tested any.

## Limits

- The scenarios were chosen by the makers of Rewind, around what its layers are meant to handle.
- Not looked at: the `.git` folder, extended attributes, owners, hard links, the modification times of folders, files
  outside the project, and anything that is not a file, such as a database or a process.
- Rewind's own interface is not driven. The steps are opened as the program opens them, but by the probe.
- A real model may not follow the request exactly. Then "changes made" says no, and that scenario counts as not tested.
- `undo.py selftest` checks the benchmark itself with four pretend agents and plain Git, whose results are known beforehand.
