# Contributing

Small fixes: just send a pull request. For anything larger, open an issue first, so that nobody works for nothing.

## Build and test

You need Rust 1.90 or newer, a C compiler, bubblewrap 0.11 or newer, and Python 3 for some tests.

```sh
cargo run -- demo
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

The tests make real sandboxes. If they fail, look at `cargo run -- doctor` first. No test needs a key or the network; please keep it that way, and use `rw_llm::scripted` or a server on 127.0.0.1.

| Crate | What it does |
|---|---|
| `core` | The types that all others share, and the idea behind them. Read this first. |
| `layers` | Files as overlay layers, the sandbox, applying and taking back |
| `llm` | Model providers and keys |
| `engine` | The session, the tools, races |
| `tui`, `buddy` | The interface and its companion |
| `cli` | The `rewind` command, settings, setup |
| `ext`, `mcp` | Skills, commands and hooks; MCP servers |
| `acp`, `lsp` | Editors; language servers |
| `accept-files`, `accept-engine` | Tests that hold the crates to the contract |

## What we look for

- **Honest messages.** Say what happened and what to do next. No blame, no jokes in errors, no claims that are not measured.
- **Nothing half there.** A smaller feature that always works is better than a large one that mostly does.
- **Tests that would fail without your change.**
- Texts in plain English: many readers have another first language.

The security promises are in [SECURITY.md](SECURITY.md). A change that touches one of them needs a test that tries to break it.

## Releases

1. Set the version in `Cargo.toml` and give the changes a heading in `CHANGELOG.md`.
2. Start the Release workflow by hand. It builds and tries everything without publishing.
3. Push a tag such as `v0.2.0`. The workflow leaves a draft release. Read it, then publish it.

`packaging/build.sh` does the same build on your machine, and `packaging/test-install.sh` tries the install script with a made-up release.

## The name

"Rewind" is a working name. These places decide what the program and its files are called; everything else is text.

| Where | What |
|---|---|
| `crates/cli/Cargo.toml` | The program. `setup`, `keys`, `update`, completions, the manual and `packaging/build.sh` follow it |
| `install.sh` | `name=`; a test compares it with the program |
| `packaging/PKGBUILD`, `packaging/flake.nix`, `.github/workflows/release.yml` | Packages |
| `crates/cli/src/config.rs`, `crates/ext/src/places.rs`, `crates/llm/src/keys.rs`, `crates/layers/src/{doctor,turn}.rs` | The folders `~/.config/rewind` and `~/.local/share/rewind`, and `rewind.toml` |
| `crates/ext/src/{prompts,agents,hooks}.rs` | `.rewind/` in projects, and variables that start with `REWIND_` |
| `crates/llm/src/keys.rs` | The entries in the desktop's key store |
| `crates/layers/src/apply.rs`, `crates/engine/src/{media,tools/fetch}.rs`, `crates/acp/src/` | Temporary files, the name that websites and editors see |
| `crates/tui/src/{lib,theme,term}.rs` | Variables that start with `REWIND_` |

To find the texts: `git grep -iw rewind`. People who have used it need their folders moved, or both names read for a while.
