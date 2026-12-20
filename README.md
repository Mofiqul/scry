# Scry

**A fast, native code editor for working with AI coding agents.**

Run your agent (`claude`, `codex`, `aider`, …) in a terminal pane. Every change it makes shows
up in the Explorer, Source Control and diffs the moment it lands on disk. Read it, edit it, stage
it and commit it without leaving the window.

Scry keeps the parts of VS Code you use every day (its look, its shortcuts, its language servers)
and drops the Electron weight. It's one GPU-drawn native window that starts fast and sits near
0% CPU when idle.

![A tab split into three terminals, with the Explorer](docs/split-terminal.png)
![Claude Code working in a terminal, its diff shown inline](docs/claude.png)
![A side-by-side diff of uncommitted changes, with Source Control and the commit graph](docs/changes.png)

## Highlights

- **Agents keep running.** Close the window and your terminals, agents and unsaved edits stay
  alive. Reopen Scry and everything is back, screens included
- **Live Source Control.** Changes appear within about 200 ms, in side-by-side or inline diffs
  with word-level highlights. Stage, discard and commit in place
- **Tabs and panes like tmux.** Split, float, zoom and drag panes. Any pane holds a terminal, a
  file or a diff
- **Language servers, no downloads.** Completion, diagnostics, hover, go to definition, rename
  and code actions, using servers you already have (including the ones inside your VS Code
  extensions)
- **Remote projects.** Open a folder over SSH or Tailscale. Scry installs its server there for
  you, and typing stays as fast as on your own machine
- **Vim mode** in files, diffs and lists. It's on by default and easy to turn off
- **VS Code's look and keys.** The 2026 themes, Codicons, file icons and default shortcuts, and
  you can drop in any VS Code colour theme

## Quick start

You need macOS 13+, [Rust](https://rustup.rs) and git.

```sh
git clone https://github.com/Mofiqul/scry.git
cd scry
scripts/bundle.sh --install    # build Scry.app and copy it to /Applications
scripts/install-cli.sh         # add the `scry` command
```

Then open a project:

```sh
scry ~/code/my-project
```

The project opens on a terminal. Start your agent there, then press **⌃⇧G** to watch its changes
come in. A few more keys to start with:

| Keys | Action |
|---|---|
| ⌘P | open a file |
| ⌘T | new terminal tab |
| ⌘\\ | split the pane |
| ⌘B | show or hide the side pane |
| ⇧⌘E / ⌃⇧G / ⇧⌘F | Explorer / Source Control / Search |
| F7 | next change in a diff |
| ⌘Enter | commit |

Downloaded the `.dmg` instead and macOS says it can't be verified? See
[how to open it](docs/installation.md#if-macos-says-scry-cant-be-verified).

More detail: [Installation](docs/installation.md) · [Keyboard shortcuts](docs/keyboard-shortcuts.md)

## Coming from VS Code

- **Same look and keys**: VS Code's 2026 themes, icons and default shortcuts
- **Same language servers**: Scry uses the servers bundled in your VS Code or Cursor extensions,
  or any on your `PATH`
- **Remote without setup**: like Remote-SSH, with nothing to install by hand
- **Extensions**: small sandboxed WebAssembly plugins with Scry's own API. VS Code extensions
  themselves don't run
- **Not there yet**: vim's window keys (`⌃w v`, `⌃w h`, …) and the native agent panel

## Documentation

| Page | What's in it |
|---|---|
| [Installation](docs/installation.md) | requirements, building, the `scry` command, updating, uninstalling |
| [User guide](docs/user-guide.md) | every feature, explained: projects, panes, terminals, editing, Source Control, diffs, vim |
| [Configuration](docs/configuration.md) | every `config.toml` setting: fonts, themes, language servers, extensions |
| [Keyboard shortcuts](docs/keyboard-shortcuts.md) | the complete list |
| [Remote projects](docs/remote.md) | SSH, Tailscale, reconnecting, troubleshooting |
| [Architecture](docs/architecture.md) | how the code is built, for contributors |
| [Contributing](CONTRIBUTING.md) | running from source, tests, code rules |

## Credits

Scry is built on [GPUI](https://www.gpui.rs/) (Zed's UI framework),
[GPUI Kit](https://github.com/longbridge/gpui-component), [Ghostty](https://ghostty.org/)'s
terminal core, [tree-sitter](https://tree-sitter.github.io/), [wasmtime](https://wasmtime.dev/)
and many more. See the [full list](docs/architecture.md#built-with).

| Component | Licence |
|---|---|
| GPUI (`gpui-pre`), GPUI Kit (Longbridge) | Apache-2.0 |
| `agent-client-protocol` | Apache-2.0 |
| libghostty-vt / `ghostty-vt`, Ghostty's Nerd Font table | MIT |
| `portable-pty` (WezTerm) | MIT |
| VS Code Codicons (`assets/icons/`) | CC-BY-4.0 |
| VS Code "Modern" file icons, 2026 theme colours | MIT |
| Symbols Nerd Font (`assets/fonts/`) | MIT |
| Material Icon Theme logos (`assets/process-icons/`) | MIT |
| Simple Icons logos (`assets/process-icons/`) | CC0 |
| tree-sitter and grammars | MIT |
