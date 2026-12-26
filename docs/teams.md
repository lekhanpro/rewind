# Workflows and guests

## Workflows

A workflow is a short script that directs many agents: a review of many files, a migration, research with cross-checks. It has the format of Claude Code's workflows, so scripts from `.claude/workflows` run too.

| You type | What happens |
|---|---|
| `/workflow` | Shows the workflows there are, and those of this session |
| `/workflow review src/` or `/review src/` | Shows the plan, asks, and runs it |
| `/workflow check every route for missing logins` | The model writes one for this task |
| `/workflow pause`, `continue`, `stop` | For the one under way |
| `/workflow resume [id]` | Goes on. Agents that are done are not asked, or paid, again |
| `/workflow save <id> [project]` | Keeps a script that the model wrote |
| `rewind workflow review src/ --yes` | The same without the interface |

- Before anything starts you see the phases, about how many agents there will be, and a rough cost once there is earlier work to go by. If it then wants many more agents, or a model or guest that was not on the page, it stops and asks. With `--yes` that question is answered with yes too.
- Each agent works on its own branch of the session. At the end their files are joined in one step, so going back to the step before undoes all of it. When two agents changed the same file, the first version stays and both are named.
- Your own scripts go into `~/.config/rewind/workflows`, those of a project into `.rewind/workflows`.
- An agent named by `agentType` can be `explorer`, `worker`, one of your own agents, or a guest such as `guest:claude`.
- How many work at the same time follows your processor, 4 to 16, unless you set `helpers` under `[tools]`.

## Guests

Claude Code, Codex, Antigravity, OpenCode, Qoder and other programs that speak the Agent Client Protocol can do the work instead of a model. Rewind starts them as you installed them, in its sandbox. What they change is in your steps, so it can be rewound, raced and applied like everything else.

| You type | What happens |
|---|---|
| `/guests` or `rewind guests` | Shows which are installed |
| `/guests claude` or `rewind --model guest:claude` | It does the work. `/guests claude/opus` names one of its models |
| `/guests off` | Back to the model |
| `rewind guests sign-in claude` | Starts the guest's own sign-in in your terminal |
| `rewind guests allow claude`, `forget claude` | Agree beforehand, or be asked again |

- Before the first start you read what the guest will see: its own settings, the network and this project. Rewind never opens the files it is signed in with.
- A guest's questions become questions of Rewind. By default it may change files without asking, because that can be rewound, and asks for commands. `guest_trust` in your config changes that. These questions are a courtesy of the guest; the sandbox is what holds it. Codex runs commands in the sandbox without asking, whatever is set.
- When you go back to a step that the guest cannot return to in its own memory, Rewind tells it in words what was said until there.
- Not covered by rewinding: what a guest writes into its own folders. Claude Code and Codex keep only their sign-in and their conversations there (Codex all of them, Claude Code those about this project), Antigravity keeps nothing. OpenCode and Qoder do not say which of their files hold what, so they see their whole folder, but what they change in it is thrown away when they end. If one of them renews your sign-in while it works here, you may have to sign in to it again.
- No guest has done a turn with the real program yet. The list says so for each until it has been tried.
