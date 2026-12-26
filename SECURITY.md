# Security

## Reporting a problem

Please do not open a public issue for something that could harm users. Use "Report a vulnerability" in the Security tab of this repository; only the maintainers see it. Say what you did, what happened, and which version and distribution you have (`rewind --version`, `rewind doctor`).

There is no promise about how fast an answer comes, and no reward. Only the newest version gets fixes.

## What counts

These are promises, and breaking one of them is a security problem:

- A command of the agent changes something outside its layers, or something in your folder before you applied it.
- A command without network access reaches the network, or talks to a program outside the sandbox.
- A command that may reach certain hosts gets a connection to a name or port that nobody agreed to, or to an address of this machine or of the networks it is in, whatever a name leads to.
- A command reads a file of your home folder that is neither part of the project nor a toolchain nor something you exposed.
- A command sees one of your API keys. That is also why Rewind does not work in the folder that it keeps its keys in, such as `~/.config`, and does not expose it.
- Applying writes outside the project, for example through a link.
- Something in a cloned project runs outside the sandbox, or loosens a setting, without your agreement.
- A key ends up in a log, an error message, a session or an export.
- A guest such as Claude Code or OpenCode leaves something in your home folder that later runs outside the sandbox, reads more of it than its page named, or starts before you agreed. What it writes to its own files is gone when it ends, except for what this page lists below.
- Rewind opens the files that another program is signed in with, or passes on what is in them.
- A plugin, or a server from the settings of a project, runs without your agreement, or gets a key or login that its page did not name.
- A login that you begin can be finished by another user of the computer.

These are not, because Rewind does not claim them:

- The model reads files of the project, `.env` included, and they go to the provider you chose. What looks like a secret is [replaced first](docs/secrets.md), but not everything is recognised. One that gets through is worth an ordinary issue, with a made-up value in the same format.
- A command that you gave network access sends data away. That is also true for a single host: the command can send it something, under any account there.
- A server behind a host that you allowed is asked for another site inside the encrypted connection. [docs/network.md](docs/network.md) lists what the rules for hosts do not cover.
- Text in a project talks the model into doing something in the sandbox.
- An attack on the Linux kernel from inside the sandbox.
- MCP servers and hooks that you agreed to run with your rights.
- A guest sends away what it can see: this project, its own settings and what it is signed in with. It has the network, because it has to reach its models.
- What a guest does to the few files it may really change: Claude Code its sign-in and its conversations about this project, Codex its sign-in and all its conversations, a guest from your own config whatever you listed as `own`.
- An MCP server that takes its key only as an argument. Linux shows the command line of a program to all users of the computer, and nobody but the server can change that. Rewind puts the key nowhere else, and warns before you agree. Prefer a server that takes it from a variable.

## Downloads

`install.sh` compares every file with the `SHA256SUMS` of its release. That finds damage. It does not prove who made the release, because the sums come from the same place; there are no signatures yet.
