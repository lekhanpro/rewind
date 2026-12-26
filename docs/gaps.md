# What people miss in other coding agents

These are the most wanted open issues of eleven coding agents, read on 25 December 2026. The number is how many people reacted to an issue.

The last column is about Rewind. Unless it says otherwise, each status was seen on 26 December 2026 in the real program, in a terminal without a window, with a scripted model in place of a real one. A few settings were only tried in the tests of the program.

| Wish | Where people ask for it | In Rewind |
| - | - | - |
| Bring the terminal companion back | Claude Code (2144) | Yes, seven of them. One stands at the edge of the conversation and shows what the agent is doing. `/buddy` lets you choose, or hides it, and `/pet` pats it. |
| Undo and rewind of chat and files together | Codex (570, 237), OpenCode, Crush | Yes. It also brings back what shell commands changed or deleted, ignored files and permissions. |
| AGENTS.md and .agents/skills | Claude Code (730) | Yes, and CLAUDE.md and the `.claude` folder too. The instructions of a subfolder come when the agent reads a file there. |
| Language server feedback after edits | Codex (625), OpenCode (66) | Yes. The model hears of new problems right after the step that caused them. Seen with clangd and with the syntax check for Python. Language servers for nine more languages are known and used if you have them, but were not tried this time. |
| Scrolling and flicker while text arrives | Claude Code (822, 334) | No flicker found. In a reply of 9,800 characters the screen was never cleared. Every update came in one piece, half of them with about 500 bytes or less. If you scroll up meanwhile, the view stays where it is. Measured on what the program sends, not on a real screen. |
| XDG folders | Claude Code (490), Codex (150), Aider (80), Qwen | Yes. With these variables set, nothing is written anywhere else in the home folder. |
| Copying without indentation and trailing spaces | Claude Code (313) | Yes. Text marked with the mouse is copied as it was written: wrapped lines are joined again, and margins and line numbers stay out. `/copy` takes the whole last answer. |
| Input methods for Chinese, Japanese, Korean | Claude Code (261) | Works as far as it was tested. Wide characters keep their width, the cursor stands right behind them, where input methods open their window, and nothing is lost when a line wraps. Not tried with a real input method. |
| Sound or notice when finished | Codex (227) | Yes. A bell and a message for the desktop, when a run ends or a question waits. By default only while another window has the focus, and `notify` in the config changes that. Not every terminal shows the message. |
| PDF and pictures as input | Codex (199), Pi, OpenCode | Yes, by `@`, by dropping or pasting, and the model can open them itself. Models that cannot look at pictures are told so. Where a server does not take PDFs, the model gets their text, for which `pdftotext` or `mutool` must be installed. |
| Finding ignored files with @ | Codex (162) | Yes. They come after the other files and are marked as ignored. In very large folders only the upper levels are listed. |
| Control over compaction | Codex (140), Crush, Goose, Pi | Yes. The config sets whether it happens by itself, when, how much stays, who writes the summary and what must be in it. `/compact` does it at once. What you said always stays word for word. |
| Work inside editors (ACP) | Crush (47), OpenCode (181), Qwen, Goose | Yes, with `rewind acp`, see [editors](editors.md). Tested with a client of our own. Not tried in a real editor yet. |
| Limit on parallel helpers | OpenCode (48) | Yes, four unless you set another number. With 0 there are none. |
| Message times | OpenCode (33) | Yes, beside each of your prompts. Going back in time also says how long ago a step was. |
| Retry now, go on by itself after a rate limit | OpenCode (29, 24) | Yes, both. It shows how long it waits, and enter tries at once. |
| Own keys, vim, light theme | Crush (47, 44, 43, 30) | Yes. `[keys]` in the config gives a key the work of another key, or a command. `/vim` turns vim keys on, with the common ones only. The colours follow the terminal, light or dark. |
| Own timeouts for tools | Gemini CLI, Cline | Yes for commands: how long they may take, and the most that the model can ask for. |
| Fewer tokens before the first word | Crush, community tests | About 2,300, for the instructions and thirteen tools together, counted in the first request of an empty project. Your own instructions, skills and MCP servers come on top. |
| Small models that print tool calls as text | Cline | Yes, the calls are carried out. Seen with the formats of Qwen, Hermes, Llama, Mistral and DeepSeek. |
| Verbose comments, tics in the answers | Claude Code (592, 263) | Not known. The instructions ask for short, plain answers and few comments. Whether that helps was not measured with real models. |
| Stuck in loops, stops half way without a sign | Gemini CLI, Crush | Yes. A model that repeats itself is told so, and then stopped. A reply that breaks off is asked for again, and one that is cut short is called incomplete. When a run ends early, it says why and what to do. |
| Keys in the system's key store | Crush | Yes, with `secret-tool` installed. Seen with GNOME Keyring. Without a key store they are in a file that only you can read. |

Left out on purpose: voice, desktop apps, and signing in with a Claude or Google account, which those companies do not allow in other programs. Prices and limits are up to the providers. Accounts of ChatGPT and OpenRouter work, but were only tested with stand-ins. Later: macOS and Windows.
