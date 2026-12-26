# Rewind in your editor

Rewind speaks the [Agent Client Protocol](https://agentclientprotocol.com) (version 1), so editors that support it can use Rewind as their agent. The editor starts `rewind acp` by itself and talks to it over standard input and output.

Before you start:

1. Run `rewind doctor` in a terminal. The sandbox must work.
2. Make sure Rewind finds its key without your shell: `rewind setup`, or the config file. An editor started from the desktop does not know the variables of your terminal.
3. Use the full path of the program (`which rewind`) if the editor says it cannot find it.

## How it works

**Your folder does not change while the agent works.** It works in a copy, and the editor shows its edits as diffs. Those diffs are not in your files yet. When a turn has changed something, a card named "Apply 3 files to your folder" shows everything that would change and asks:

| Answer | What happens |
| - | - |
| Apply to my folder | The files are copied. The card then says "Applied 3 files to your folder". |
| Apply now, and after every turn of this session | The same, and later turns do not ask. |
| Not now | Nothing is copied. The changes stay in the session, and `/apply` copies them later. |

If you write the next prompt instead of answering, that counts as "Not now".

The session setting **Apply changes** says how this goes: `Ask after each turn` (the default), `Apply after each turn`, or `Only with /apply`. Even with `Apply after each turn` Rewind stops and shows you the changes when

- you and the agent changed the same lines of a file (your other edits stay, and the agent's changes are added to them),
- a file has text in your editor that is not saved and that the agent has not read, or
- a file could run by itself or leads out of the project, such as `.vscode/tasks.json`, `.envrc`, git hooks, CI workflows and links.

Some editors have a setting that says yes to all questions of agents. It then also says yes to applying.

### Commands

Type these as a prompt:

| Command | What it does |
| - | - |
| `/apply` | Copies the changes into your folder |
| `/apply-only src/a.rs` | Copies only these files or folders. Without a name: all but those where you and the agent changed the same lines |
| `/undo` | Puts back what the last apply replaced. It works for applies made since the session was opened |
| `/changes` | Shows what is not in your folder yet |
| `/rewind` | Lists the points you can go back to. `/rewind 12` goes there, with the conversation and the files |

The commands of the terminal are there, too, such as `/plan`, `/compact`, `/check`, `/bisect`, `/context`, and your own commands and skills.

After `/rewind` your editor still shows the later messages, because the protocol has no way yet to take them away. The agent does not know them any more. Nothing is lost: the answer names the number that brings you back.

### Settings of a session

- **Mode**: `Build`, or `Plan`, which only looks around and answers with a plan.
- **Model**, and **Effort** where the model has it. The list comes from the providers you have set up.
- **Apply changes**, as above.

### Unsaved text

If your editor offers it, the agent reads files as they are in the editor, with what you have not saved. Commands, tests and searches only see saved files, and Rewind tells you when that makes a difference.

It is still best to save before you send a prompt. If you save one of the files while the agent is changing it, your edit stays: Rewind adds the agent's changes to it, or asks for a look when both of you changed the same lines.

### What only the terminal can do

Races of several attempts, talking to the agent while it works (your message waits for the end of the turn), and the timeline. A session is the same in both, but only one of them can have it open. Close it in the editor, and `rewind sessions` lists it with the number to open it with. The other way round, it is in the history of the editor.

## Zed

Open the settings file (`zed: open settings file`) and add:

```json
{
  "agent_servers": {
    "Rewind": {
      "type": "custom",
      "command": "rewind",
      "args": ["acp"],
      "env": {}
    }
  }
}
```

Then start a new thread in the Agent Panel and choose Rewind. `dev: open acp logs` shows the messages when something goes wrong.

## JetBrains IDEs

You need the AI Assistant plugin, but no subscription. In the AI Chat window choose "Add Custom Agent", or edit `~/.jetbrains/acp.json`:

```json
{
  "default_mcp_settings": {
    "use_custom_mcp": true,
    "use_idea_mcp": false
  },
  "agent_servers": {
    "Rewind": {
      "command": "/home/you/.cargo/bin/rewind",
      "args": ["acp"],
      "env": {}
    }
  }
}
```

JetBrains IDEs save files by themselves when you switch windows. If you type in a file that the agent is changing, expect the conflict described above.

## Neovim

One of these plugins:

[CodeCompanion](https://github.com/olimorris/codecompanion.nvim). It has no adapter for Rewind, so this one builds on another that needs no login:

```lua
require("codecompanion").setup({
  adapters = {
    acp = {
      rewind = function()
        return require("codecompanion.adapters").extend("opencode", {
          name = "rewind",
          formatted_name = "Rewind",
          commands = { default = { "rewind", "acp" } },
        })
      end,
    },
  },
  interactions = { chat = { adapter = "rewind" } },
})
```

[agentic.nvim](https://github.com/carlos-algms/agentic.nvim):

```lua
{
  "carlos-algms/agentic.nvim",
  opts = {
    provider = "rewind",
    acp_providers = {
      rewind = { name = "Rewind", command = "rewind", args = { "acp" }, env = {} },
    },
  },
}
```

[avante.nvim](https://github.com/yetone/avante.nvim):

```lua
require("avante").setup({
  provider = "rewind",
  acp_providers = {
    rewind = { command = "rewind", args = { "acp" }, env = {} },
  },
})
```

## Emacs

With [agent-shell](https://github.com/xenodium/agent-shell):

```elisp
(require 'agent-shell)

(defun my-rewind-config ()
  (agent-shell-make-agent-config
   :identifier 'rewind
   :mode-line-name "Rewind"
   :buffer-name "Rewind"
   :shell-prompt "Rewind> "
   :shell-prompt-regexp "Rewind> "
   :client-maker (lambda (buffer)
                   (agent-shell--make-acp-client
                    :command "rewind"
                    :command-params '("acp")
                    :context-buffer buffer))))

(add-to-list 'agent-shell-agent-configs #'my-rewind-config)
```

Then `M-x agent-shell` and choose Rewind.

## VS Code

VS Code has no support of its own. With the extension [ACP Client](https://marketplace.visualstudio.com/items?itemName=formulahendry.acp-client), add this to `settings.json`:

```json
{
  "acp.agents": {
    "Rewind": {
      "command": "rewind",
      "args": ["acp"],
      "env": {}
    }
  }
}
```

This replaces the list of agents the extension comes with, so copy those you want to keep. Leave `acp.autoApprovePermissions` at `ask`, or every change is applied without a question.

## What was tested

On 25 December 2026, with a scripted model in place of a real one:

- A strict client that checks every message against the published schema of the protocol, over whole sessions with the real engine and the real sandbox (`cargo test -p rw-acp`).
- The [test kit of the protocol](https://github.com/agentclientprotocol/acp-tck), version 0.6.0 for protocol version 1: conformant, no failures. It skips what Rewind does not offer, such as login, deleting and renaming sessions, and subagent sessions.
- The client of the official Python SDK 1.1.0: a session with edits, a command, a question, an apply and an undo.

All of these ran the library behind `rewind acp` through an example program, since the command itself was not there yet.

**None of the editors above was tested.** They were not installed on the machine. Their settings are written from their own documentation and source of that day:

| Editor | Settings taken from |
| - | - |
| Zed | its documentation of custom agents |
| JetBrains | its documentation of `acp.json` |
| CodeCompanion | its documentation, and the source of `extend` and of its OpenCode adapter |
| agentic.nvim | its README |
| avante.nvim | its default configuration |
| agent-shell | the source of its OpenCode agent; `agent-shell--make-acp-client` is internal to it and may change |
| ACP Client for VS Code | its `package.json` |

To try a client without a key or a real model, run the example agent in place of `rewind acp`: `cargo run -p rw-acp --example fake_agent`.
