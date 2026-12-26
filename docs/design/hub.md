# Models, accounts, guests, plugins, workflows and the crew view

The owner's wish: every way to connect that is possible, for every user: MCP servers, models, skills, plugins, local models (Ollama), free models, own keys, account logins, and agents working together with an
overview as good as Antigravity's agent manager and workflows like Claude Code's. This page is binding. Pages quoted here were read on 2026-12-25; read them again before building on them.

## 1. What each company allows (never break these)

| Company | Rewind may | Rewind must not | Source |
|---|---|---|---|
| OpenAI | Offer "Sign in with ChatGPT" as an open-source, locally run app: PKCE, loopback redirect on 127.0.0.1, dynamic client. Usage comes out of the user's plan. | Reuse the client id of Codex | developers.openai.com/siwc/token-sharing-open-source |
| OpenRouter | Offer its PKCE login, which gives the user a key | | openrouter.ai/docs/guides/overview/auth/oauth |
| Anthropic | Take an API key. Start the user's own, unmodified Claude Code, in which they signed in themselves. Running it in a product requires agreeing to Anthropic's Commercial Terms, unless agreed otherwise. | Offer claude.ai login; read, store or pass on its tokens; send requests with them; use the Agent SDK or adapters built on it with a subscription; remove, disable or restrict a way to sign in that is built into Claude Code; handle `CLAUDE_CODE_OAUTH_TOKEN` | code.claude.com/docs/en/legal-and-compliance |
| Google | Take a Gemini API key (it has a free tier, whose content Google may use to improve its products). Start the unmodified Antigravity CLI `agy` as a guest: headless, ACP, or "as a tool or subagent from another harness". It sees only Antigravity's part of `~/.gemini`; its Google sign-in lies in the keyring and is out of reach, a Gemini API key or Application Default Credentials are not. | Use the login of Gemini CLI or Antigravity itself; use `agy` as a bare model behind our own loop | antigravity.google/terms, gemini-cli tos-privacy.md |
| OpenCode Zen | Take the user's own key for paid models. Start the user's own OpenCode as a guest. | Offer the free Zen chat models directly: "Free-tier chat models require OpenCode" | opencode.ai/docs/zen |
| Qoder | Start `qoder --acp` as a guest, in which the user signed in | Call its models directly | docs.qoder.com/cli/acp |
| GitHub Copilot | Nothing for now: no official statement found | | |

Never: a shared or built-in key, another program's client id, a disguised user agent, reading another program's credential files, getting around a limit. The interface says in one honest line what each way costs,
what the company may do with the content if that is known, and that prices and free offers change. If a rule is unclear, leave the way out and say so.

## 2. `crates/connect` (rw-connect): models and accounts
- One catalogue of providers: id, name, how to connect (login, key, local, own address), page to get a key, what is known about cost and free use, with the official page each fact comes from. All that rw-llm knows, plus every
  provider with an official OpenAI- or Anthropic-compatible address that is useful for coding (check Groq, Cerebras, Mistral, xAI, Z.ai, Moonshot, MiniMax, Alibaba, Together, Fireworks, NVIDIA, Cloudflare, Zen). Only facts found on official pages.
- Logins: ChatGPT and OpenRouter. System browser, or a link to open elsewhere; state and PKCE checked; loopback only; cancel at any time. Tokens go where `rw_llm::keys` keeps keys, are renewed before they end, by one process at a time, and can be removed with a real sign-out.
- Local models: finds Ollama, LM Studio, llama.cpp, vLLM and others that answer on this machine's usual ports or `OLLAMA_HOST`, within 300 ms, never scanning the network. `OLLAMA_HOST` may lead to another machine; then the host is named and it is not called local. Lists models with size and context, says which can call tools, can pull an Ollama model with progress when asked.
- Free models: a live list from what is connected (OpenRouter's zero-price models, Gemini's free tier, local ones), marked with what is known about limits and data use. Nothing is called free without a source.
- API for the interface: `catalogue()`, `status()`, `start_login()`, `add_key()`, `test()` (one tiny request, and only when the user asks), `models()`.

## 3. `crates/guests` (rw-guests): other agents inside Rewind
Claude Code, Codex, Antigravity, OpenCode, Qoder and any program that speaks the Agent Client Protocol can work as a guest: as a helper, as a lane in a race, or as the main agent of a run. **Everything a guest changes is captured in
Rewind's steps, so it can be rewound**, which none of them offers across tools.
- Finds installed programs without starting them. Starts them unmodified: ACP where the official program has it, else its documented headless mode with streaming JSON (`claude -p`, `agy -p`, `codex app-server` or `exec`).
- Runs inside our sandbox on the run's layers. It can see its own settings folder, which it needs to be signed in, and the network. Rewind never opens those files. The user is asked once per program, in plain words, what it will see.
- Signing in happens in the program itself, started for the user in their terminal. A guest that is not signed in says how.
- Its text, tools, plans, questions and usage become our events; its permission questions become ours.

## 4. `crates/plugins` (rw-plugins)
- A plugin is a folder or git repository with any of: skills, commands, agents, hooks, MCP servers, workflows, themes. Reads Rewind's own manifest and Claude Code's `.claude-plugin/plugin.json` and `marketplace.json`; OpenCode and Codex formats where they are plain files. Foreign code plugins (JavaScript modules) are named as not supported.
- `add` from a folder, git address or marketplace, pinned to a commit; `update` shows what changes; `remove`; `on` and `off`; `list`. Before anything is switched on, a page shows exactly what it brings: commands it would run, servers it starts, addresses. Hooks and servers need a yes of their own, and again when they change.
- MCP: search the official registry, add by name or address, sign in with OAuth where the server has it, import from the settings of Claude Code, Codex, OpenCode, VS Code and Cursor (servers only, never secrets), a health check for each server.

## 5. `crates/flow` (rw-flow): workflows
- A workflow is a short script that directs many agents. Same shape as Claude Code's, so existing ones run: `export const meta`, `agent(prompt, opts)`, `parallel()`, `pipeline()`, `phase()`, `log()`, `args`, `budget`, `workflow()`, answers checked against a JSON schema. JavaScript in a small embedded engine with no files, network, clock or randomness of its own; limits on memory, time and the number of agents.
- Files: `.rewind/workflows`, `~/.config/rewind/workflows`, `.claude/workflows`. The model can write one for a big task; the user sees phases, number of agents and rough cost before it starts.
- **Each agent works on its own branch of the session**, so none disturbs another. At the end their changes are joined; files changed by several are shown, not guessed. The whole workflow is one thing to rewind.
- A journal allows pausing, stopping, editing and going on: finished agents are not paid for twice.
- Runs against a trait, so that agents can be the user's models, subagents from files, or guests.

## 6. `crates/crew` (rw-crew): the crew view
One screen for everything that works at the same time: helpers, races, workflows, guests. A full-screen view and a slim strip above the prompt. Its state is a plain value fed by events, drawn by a pure function, so it can be tested alone.
- Left, the tree: goal, phases, agents beneath them; each line with state, one-line activity, time, tokens or cost. Right, the chosen agent: live transcript, plan, changed files, its result.
- **Inbox first**: whatever waits for the user (a question, a permission, a conflict, a finished result) is on top, can be answered in place, from any view, with one key. Finished work can be reviewed and commented on; a comment goes back to that agent.
- Steer, pause, stop, retry an agent, open its branch, compare two, keep one, rewind the whole crew to a moment.
- Same calm look as `v2.md`: plenty of air, few lines, one accent colour, no boxes in boxes; smooth but quiet motion; clear at 80x24 and at 200x60; every key shown where it is needed; works with the mouse.
- 100 agents at 60 updates a second stay under 5 ms a frame.

## 7. Speed, for all of it
First paint under 50 ms. Nothing here runs at start except reading the settings; programs, servers and lists are looked up in the background. Typing never waits. Connections are kept open. No feature costs time when it is not used.
