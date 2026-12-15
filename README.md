# Scry

A lightweight, native code editor for working with AI coding agents. It is built to replace VS Code.

Scry keeps the parts of VS Code you use every day and drops the Electron weight. You get file
editing with language servers, an Explorer, Quick Open, Source Control with live diffs, and
terminals in tmux-style tabs and panes. It all runs in one GPU-rendered native window with no web
technology. It starts fast, sits near 0% CPU when idle, and keeps every open project alive.

Scry is designed for how code gets written now. Run your agent (`claude`, `codex`, `aider`, …) in
a terminal pane, or talk to it in the native agent panel over the Agent Client Protocol. Every
change it makes appears in the Explorer, Source Control and diff views the moment it lands on
disk. You read, edit, stage and commit without leaving the window, and with full vim mode if you
want it.

Close the window and your agents keep running: a background server holds the terminals and
unsaved edits, and the next window picks them up where you left them. The same server runs on
other machines too, so you can open a project over SSH or Tailscale and work on it as if it were
local.

![Scry: a tab split into three terminals (a dev server's log, a shell and nnn), with the Explorer](docs/split-terminal.png)
![Scry: Claude Code working in a terminal tab, its diff shown inline](docs/claude.png)
![Scry: a side-by-side diff of uncommitted changes, with Source Control and the commit graph](docs/changes.png)

### Coming from VS Code

- **Same look and keys.** VS Code's 2026 themes, Codicons and file icons, and its default
  shortcuts (⌘P, ⌘B, F12, F2, ⌘., ⇧⌘E, ⌃⇧G, …)
- **Same language servers.** Scry runs the native servers already bundled in your installed VS
  Code or Cursor extensions, or any server on PATH. Nothing is downloaded
- **Remote, without the setup.** Like Remote-SSH, but there's nothing to install by hand: Scry
  uploads its server to the host on first connect
- **Extensions** (spec Article 13): WebAssembly components with Scry's own API, sandboxed and
  idle when you aren't typing. Vim mode is one, built in; yours go in `~/.config/scry/extensions/`
- **Still to come.** Vim's window keys (spec 9.8) and other features marked **Planned** in the
  spec

### Built with

Scry stands on these open-source projects:

- **[GPUI](https://www.gpui.rs/)** (`gpui-pre`): Zed's GPU-accelerated UI framework, drawn with
  Metal on macOS. Every pixel of Scry's window goes through it
- **[GPUI Kit](https://github.com/longbridge/gpui-component)** (Longbridge): the component
  library on top of GPUI, including the code editor that Scry's file panes are built on
- **[libghostty-vt](https://ghostty.org/)** (`ghostty-vt`): Ghostty's terminal core. It parses
  terminal output and encodes keys in the window, and keeps a mirror of each screen on the
  server so a reattached terminal comes back as it was
- **[portable-pty](https://github.com/wezterm/wezterm/tree/main/pty)** (WezTerm): the
  pseudo-terminal your shell and agents run in
- **[agent-client-protocol](https://agentclientprotocol.com)**: the protocol the agent panel
  speaks to Claude, Codex, OpenCode, Copilot and pi
- **[wasmtime](https://wasmtime.dev/)** (Bytecode Alliance) and
  **[wit-bindgen](https://github.com/bytecodealliance/wit-bindgen)**: the extension runtime and
  its API bindings
- **[tree-sitter](https://tree-sitter.github.io/)** with `tree-sitter-highlight`: syntax
  highlighting in the editor and on both sides of every diff
- **[imara-diff](https://github.com/pascalkuthe/imara-diff)** and
  **[similar](https://github.com/mitsuhiko/similar)**: line diffs (histogram) and word-level
  diffs within changed lines
- **[notify](https://github.com/notify-rs/notify)** with `notify-debouncer-full`: FSEvents (and
  inotify on Linux servers) file watching behind the live updates
- **[lsp-types](https://github.com/gluon-lang/lsp-types)**: the protocol types for Scry's own
  language-server client, shared with GPUI Kit's editor
- **[serde](https://serde.rs/)**, `serde_json` and **[toml](https://github.com/toml-rs/toml)**:
  config, session and the client–server messages
- **[objc2](https://github.com/madsmtm/objc2)**: native macOS menus
- **[trash](https://github.com/Byron/trash-rs)**: sending deleted files to the Trash
- **[VS Code Codicons](https://github.com/microsoft/vscode-codicons)** and VS Code's file icons and
  2026 themes: the look
- **[Symbols Nerd Font](https://www.nerdfonts.com/)**, Ghostty's Nerd Font placement rules,
  **[Material Icon Theme](https://github.com/material-extensions/vscode-material-icon-theme)**
  and **[Simple Icons](https://simpleicons.org/)**: prompt icons and the program logos on
  terminal tabs

> The full behaviour is defined in [`specs/scry.md`](specs/scry.md) and
> [`specs/client-server.md`](specs/client-server.md), which are split into numbered articles and
> sections. Code comments cite them as `spec 9.4`, `client-server.md 6.2` and so on. **Update the
> spec before the code.**

---

## Contents

- [Features](#features)
- [Getting started](#getting-started)
- [Usage](#usage)
- [Configuration](#configuration)
- [Keyboard shortcuts](#keyboard-shortcuts)
- [Architecture](#architecture)
- [Project layout](#project-layout)
- [Development](#development)
- [Design constraints](#design-constraints)
- [Third-party assets and licences](#third-party-assets-and-licences)

---

## Features

### Highlights

- **Detach and attach.** Close the window and your agents, shells and unsaved edits keep running.
  Reopen Scry and they're back, screens included
- **Remote projects.** `scry ssh://host/path` or `scry tailscale://machine/path`, or pick a server
  in **Open Remote…**. Typing stays local, so keystrokes are as fast as on your own machine
- **Agent panel.** Claude, Codex, OpenCode, Copilot and pi over ACP, with plans, tool calls,
  diffs and permission prompts drawn as native UI
- **Tabs and panes.** Like tmux or iTerm: split, float, zoom, and drag panes between tabs. Any
  pane holds a terminal, a file or a diff
- **Source Control with live diffs.** Every change an agent makes shows up within about 200 ms,
  in side-by-side or inline diffs with word-level highlights
- **Language servers with no downloads.** Diagnostics, completion, hover, go to definition, code
  actions and rename, using servers you already have
- **Vim everywhere.** Scry's own engine, in file panes, diffs and lists
- **Native and light.** One GPU-drawn window, no web technology, near 0% CPU when idle

### Agents (spec Articles 12 and 14)
- **In a terminal.** Every project opens on a terminal. Run `claude`, `codex`, `aider` or a plain
  shell, or set `agent_command` to start your agent there automatically
- **In the agent panel** (⌥⌘B, or ⌘L to jump to its prompt). Scry talks to agents over the
  [Agent Client Protocol](https://agentclientprotocol.com):
  - Built-in agents are found on the project's machine (installed, or through `npx`): Claude,
    Codex, OpenCode, Copilot and pi. Add your own with `[[agents]]` in `config.toml`
  - Replies stream in as Markdown. Thinking folds into one line, plans show as a checklist, and
    tool calls show their output. An edit shows its diff and opens in a diff pane
  - Permission requests become buttons (allow once / always / reject)
  - `@` completes project files (sent as links), and `/` completes the agent's commands
  - Agents read and write through Scry's buffers, so they see your unsaved edits
  - When an agent wants to leave planning, the plan shows with **Approve** (⌘↵), **Keep
    planning** and **Edit plan** (⌘E), which opens the plan file in a pane beside you
  - Threads are tabs above the panel. They are kept across restarts, and **Continue** picks up a
    thread whose agent ended, in the same session when the agent supports it

### Tabs and panes (spec 4.5, 4.9, 9.8)
- **Project switcher** in the title bar: open projects grouped by server, and a `●` for
  background changes
- **Tabs** per project, shown as pills with a stack of their panes' icons, the focused pane's
  title and folder, and a `●` while a file in them is unsaved
- **Panes**: split right (⌘\\) or down (⌘K ⌘\\), float a pane above the others as a movable,
  resizable card, zoom one to fill the tab (⌘⇧↵), and drag a pane by its header onto another
  pane or another tab
- Panes and tabs **animate** to their new places (off with `animations = false` or macOS' Reduce
  Motion)

### Detach, attach and remote (client-server.md 5, 6, 6A)
- The window always talks to a **background server**, even for local projects. Closing the window
  detaches. Closing a project with running terminals or unsaved edits asks **Detach** or **Stop**
- **Quit Server** (app menu) or `scry --kill-server` stops it. With no clients, terminals or
  unsaved edits it exits on its own after ten minutes
- **SSH**: `scry ssh://user@host/path` uses your SSH config and agent. On first connect Scry
  uploads the matching server (macOS arm64 / x86_64, Linux x86_64) to `~/.scry/bin`
- **Tailscale**: `scry tailscale://machine/path` connects to a listener installed with
  `scry-server install-service`. It accepts only the machine owner's Tailscale user and an
  allowlist, and never tagged devices
- **Open Remote…** (⌘⇧O) lists saved servers and their status, browses a server's folders and
  opens one. You can disconnect or stop a server from there
- **Staying connected**: a dropped link reconnects by itself with backoff. The status bar says
  **Reconnecting to ‹host›…**, and terminals keep their screens and carry on when it's back

### Editor (spec Articles 9–11)
- File panes built on GPUI Kit's code editor: previews, atomic saves, reload when the file
  changes on disk, soft wrap, search and replace, multiple cursors
- Tree-sitter highlighting for Rust, JS/JSX, TS/TSX, Python, Go, JSON, TOML, YAML, Bash, CSS,
  HTML, C and Markdown
- **Git gutter**: added / modified / deleted marks against the index, updated as you type
- **Quick Open** (⌘P): fuzzy file search, recent files, `:line`, `@symbol`, and pasted paths
- **Markdown preview**, in place (⌘⇧V) or to the side (⌘K V), with two-way scroll sync
- **Copy location** (⌥⌘C) copies `file.rs:10` or `file.rs:10-14`, ready to paste into an agent
- Native macOS right-click menu with shortcuts
- **Language servers**: diagnostics, completion (VS Code-style suggest widget), hover cards, go
  to definition, document symbols, code actions and rename across files. Servers are found on
  the project's machine, on PATH or inside installed VS Code / Cursor extensions. Nothing is ever
  downloaded
- **Vim mode** (Scry's own engine): motions, operators, text objects, registers, `.` repeat,
  Visual / Visual Line / Visual Block, ex commands (`:w`, `:e`, `:s`, `:rename`, …), and
  Neovim's LSP keys (`gd`, `K`, `grn`, `gra`)

### Source Control (spec Article 6)
- Changed files grouped like VS Code: **Staged Changes / Changes / Merge Changes**, with
  status letters (M, A, D, R, U, C) in the 2026 theme's git colours
- Follows the repository of the folder you're in, including the focused terminal's folder
- List or tree view, plus a filter field that takes plain text or globs (`*.rs`, `src/**/mod.rs`)
- **Live updates** within about 200 ms of a change on disk or in the index. Rows that just
  changed flash briefly
- Stage, unstage and discard per file, per group or per folder. Discarded untracked files go to
  the Trash and are never deleted outright
- Commit box with ⌘Enter, a split button for **Commit / Commit (Amend) / Commit & Push**, and
  hooks that run in the background
- **✨ Generate Commit Message**: sends the staged diff to a configurable AI command
  (`claude -p` by default)
- **Graph**: VS Code's commit graph with lanes, ref badges and expandable commits, each opening
  read-only diffs

### Diff view (spec Article 8)
- Side-by-side (synced scrolling, filler rows, curved change ribbons in the gutter) or inline
- Line plus word-level highlights, tree-sitter syntax colours on both sides, an overview ruler,
  and folded unchanged regions
- Virtualized custom element, so only visible rows are drawn
- Change navigation (F7 / ⇧F7, `]c` / `[c`), and jump to the file at the current line (⌘E)

### Explorer (spec Article 7)
- Every tracked and untracked file, with gitignored entries dimmed and loaded lazily
- Follows the focused terminal's working directory
- Git decorations on files and folders, compacted single-child folders, and indent guides
- Context menu: new file / folder, rename inline, cut / copy / paste, delete to Trash, reveal in
  Finder, and copy path
- Drag and drop within the tree (moves) and from Finder (copies, uploaded for remote projects)

### Terminal (spec Article 12)
- Terminals are panes in the editor area, each with its own login shell. ⌘T opens one in a new
  tab, and a split opens one beside the focused pane, in the same folder
- Powered by **libghostty-vt** (Ghostty's terminal core): full colour, mouse reporting,
  scrollback, the Kitty keyboard protocol and bracketed paste
- Titles and icons follow the foreground process (`zsh`, `claude`, `nvim`, `cargo`, …), with
  app-style logos for common tools and agents
- The working directory is tracked (OSC 7, or read from the process) and drives the Explorer and
  Source Control
- Drawn on a whole-pixel grid like Ghostty and iTerm2: crisp text on 1× displays, Nerd Font icons
  sized by Ghostty's rules, and box-drawing characters that join with no gaps
- Select (⌥ for a rectangle), double- and triple-click, ⌘C / ⌘V. Hold Shift to select in
  programs that use the mouse

### Application (spec Articles 3–5)
- **One window, many projects**: each folder gets its own tabs, panes and terminals, all kept
  alive in the background. A project doesn't have to be a git repository
- **Single instance**: `scry <path>` hands the path to the running app over a Unix socket
- **Session restore**: projects, tabs, splits, open files and the window position come back on
  relaunch
- **Colour themes**: Scry Dark and Scry Light (VS Code's "2026" themes) follow the OS
  appearance. Add your own as TOML, or drop VS Code colour themes (`.json`) into
  `~/.config/scry/themes/`; pick one with ⌘K ⌘T (live preview, saved to `config.toml`)

---

## Getting started

### Requirements
- **macOS** for the app (the first platform; the code is kept portable for Linux and Windows).
  The server also runs on **Linux x86_64**
- **Rust 1.100.1**. [`rust-toolchain.toml`](rust-toolchain.toml) pins it, so `rustup` installs
  it automatically
- **git** on PATH. Apple's `/usr/bin/git` shim is swapped for the real Xcode git automatically
- Network access on the first build, to download Ghostty's prebuilt `libghostty-vt` (checked
  against pinned SHA-256s). Neither Zig nor Xcode's Metal toolchain is needed for the app
- Optional: **Zig 0.17** and `cargo zigbuild`, only to build the Linux server

### Run from source

```sh
cargo run -p scry-app -- /path/to/repo   # debug build (deps optimized, so it's smooth)
cargo test --workspace                   # unit and server tests
```

Debug builds run as a **separate instance** from an installed Scry, with their own sockets,
session and server, and a `DEV` badge in the title bar. That way you can develop Scry while using
Scry (spec 3.3). After rebuilding, run `scry --kill-server` (or **Quit Server**) so the dev server
restarts from the new build.

### Build and install the app

```sh
scripts/bundle.sh             # builds build/Scry.app (release, icon, Info.plist, ad-hoc signed)
scripts/bundle.sh --install   # ...and copies it to /Applications
scripts/install-cli.sh        # links `scry` into /usr/local/bin
```

`bundle.sh` also builds `scry-server` for `aarch64-apple-darwin`, `x86_64-apple-darwin` and
`x86_64-unknown-linux-gnu` into `Contents/Resources/servers/`, for upload to SSH hosts. A target
whose toolchain is missing (Linux needs Zig) is skipped with a warning.

---

## Usage

```sh
scry                              # open Scry (restores the last session)
scry ~/code/api .                 # open each path as a project (or focus it if already open)
scry ssh://me@box/~/code/api      # open a project on another machine over SSH
scry tailscale://box/home/me/api  # ...or through its Tailscale listener
scry --kill-server                # stop the background server (terminals end)
scry --new-instance .             # a throwaway window: no hand-off, no session read or written
```

You can also open projects with ⌘O, **Open Remote…** (⌘⇧O, which lists each server's recent
folders), by dropping a folder on the window or Dock icon, or with Finder's **Open With → Scry**.

On a machine you want to reach over Tailscale, install the listener once:

```sh
scry-server install-service     # launchd agent on macOS, systemd user unit on Linux
scry-server uninstall-service
```

---

## Configuration

`~/.config/scry/config.toml`. Every key is optional. The file is watched, so saving applies the
settings at once, and a broken save keeps the current settings and shows the error.

```toml
vim_mode = true                       # vim keys everywhere except the terminal
soft_wrap = true                      # wrap long lines in file panes
agent_command = "claude"              # run in the project's first terminal
commit_message_command = "claude -p"  # Generate Commit Message (default if `claude` is on PATH)

ui_font = "SF Pro"                    # sidebar, tabs, status bar (default: system font)
code_font = "Menlo"                   # diff, editor, terminal
symbol_font = "Symbols Nerd Font"     # icon glyphs the code font lacks (bundled)
code_font_size = 12                   # 8–32
terminal_font_size = 12               # 8–32
terminal_line_spacing = 1.0           # 1–2, a multiple of the font's height
animations = true                     # panes and tabs move rather than jump
font_thicken = false                  # macOS font smoothing (applies after a restart)

[lsp.rust]                            # override, add or disable a language server
command = "rust-analyzer"
args = []
enabled = true

[[agents]]                            # an ACP agent for the agent panel
name = "My agent"                     # (named like a built-in, it replaces it)
command = "my-agent-acp"
args = []
env = {}

[tailscale]                           # on a server: who else may connect over Tailscale
allow = ["alice@example.com"]
```

Files under `~/.config/scry/` (debug builds use the `-dev` names):

| File | Purpose |
|---|---|
| `config.toml` | settings (above) |
| `session.toml` / `session-dev.toml` | window position and open hosts, plus a copy of the tabs for when there's no server layout |
| `layout.toml` | every project's tabs and panes, written by the local server |
| `servers.toml` / `servers-dev.toml` | saved servers and recently opened folders |
| `scry.sock` / `scry-dev.sock` | single-instance hand-off between windows |
| `server.sock` / `server-dev.sock` | the background server |

---

## Keyboard shortcuts

A selection. The spec lists them all.

| Keys | Action |
|---|---|
| ⌘O / ⌘⇧O | open a folder / Open Remote… |
| ⌃Tab / ⌃⇧Tab | next / previous project |
| ⌘T, ⌃⇧\` | new tab with a terminal |
| ⌘1…⌘9, ⌘⇧] / ⌘⇧[ | switch tab |
| ⌘\\ / ⌘K ⌘\\ | split right / down |
| ⌘K ⌘←→↑↓ | focus the neighbouring pane |
| ⌘⇧↵ | zoom the pane to fill the tab |
| ⌘W | close the pane (then the project) |
| ⌘B / ⌥⌘B | toggle left pane / agent panel |
| ⌘L, ⌘N | ask the agent / new agent thread |
| ⇧⌘E / ⌃⇧G | Explorer / Source Control |
| ⌘P | Quick Open |
| ⌘E | open the diff's file at the current line |
| F7 / ⇧F7 | next / previous change |
| ⌃⌘1 / ⌃⌘2 | side-by-side / inline diff |
| ⌘Enter | commit |
| Space / ⌘⌫ | stage (or unstage) / discard selected |
| ⌘S | save |
| ⌥⌘C | copy `file:line` |
| F12 / F2 / ⌘. | go to definition / rename / code actions |
| ⌘K V, ⌘⇧V | Markdown preview to the side / in place |
| ⌘\` | toggle focus between terminal and file list |

---

## Architecture

### Overview

Scry is a client and a server. The window (the client) draws everything and handles input. A
server owns everything that touches the project's disk or runs a process. Locally the server is
a background daemon; remotely it is the same code on another machine. It is a Cargo workspace
with four crates:

```
┌───────────────────────────────────────────────────────────────────────────┐
│ scry-app  (the client, GPUI: everything you see)                          │
│                                                                           │
│  main.rs ── Workspace (window, title bar, project switcher, layout save)   │
│                 └── Project (one per open folder)                         │
│                       ├── left card:   FileList (SCM) · Explorer · Graph  │
│                       ├── middle card: tabs ─► split tree of panes        │
│                       │                 ├── TerminalView (libghostty-vt)  │
│                       │                 ├── FileEditor (GPUI Kit editor   │
│                       │                 │     + vim + LSP + gutter)       │
│                       │                 └── DiffView (custom element)     │
│                       ├── right card:  AgentPanel (ACP client)            │
│                       └── status bar                                      │
│                                                                           │
│  Backend (one per project) ─► Link (per host: heartbeat, reconnect)       │
│                            ─► Connection (requests, events, tunnels)      │
└──────────────────────────────┬────────────────────────────────────────────┘
                               │ scry-proto frames over a Unix socket,
                               │ `ssh` stdin/stdout, or Tailscale TCP
┌──────────────────────────────▼────────────────────────────────────────────┐
│ scry-server  (headless daemon, no GPUI)                                   │
│  repositories · watchers · file IO · unsaved buffers · layout             │
│  PTYs + a libghostty-vt mirror per terminal · LSP tunnels · ACP agents    │
│  launch (daemon, --stdio relay) · tailscale (listener, whois check)       │
└──────────────────────────────┬────────────────────────────────────────────┘
                               │ plain Rust calls
┌──────────────────────────────▼────────────────────────────────────────────┐
│ scry-core  (no UI, unit-tested)                                           │
│  git · repository · status · content · diff · highlight · watcher · ops   │
│  graph · files · file_ops · filter · pty · config · session · servers     │
│  ipc · lsp · agents · markdown · commit_message · programs                │
└──────────────────────────────┬────────────────────────────────────────────┘
                               │
     git CLI · FSEvents / inotify · language servers · ACP agents · $SHELL (PTY)
```

- **`scry-core`** holds every piece of logic that can be tested without a window: running git,
  parsing status, computing diffs, highlighting, watching, file operations, PTYs and the LSP
  client
- **`scry-proto`** defines the messages between client and server and how they are framed
- **`scry-server`** serves `scry-core` over a connection. The app links it and runs it as
  `scry --server-daemon`; the standalone `scry-server` binary is what remote hosts run
- **`scry-ext`** is the extension host (spec Article 13): WebAssembly components on wasmtime,
  against `wit/scry-ext.wit`. **`scry-ext-api`** is the Rust SDK extensions are written with, and
  `extensions/vim` is the built-in vim extension
- **`scry-app`** owns the views, input, layout and drawing. It reaches the disk and processes
  only through `Backend`. When the daemon can't start (and in tests), `Backend` runs `scry-core`
  in-process instead, without detach

### What runs where

| Client (`scry-app`) | Server (`scry-server`) |
|---|---|
| views, input, layout, animation | repositories, git, status, diffs' file contents |
| vim engine, diff layout and drawing | file watching, reads, atomic writes, Explorer operations |
| the editor and its text as you type | unsaved buffers (sent debounced), so they survive detach |
| terminal drawing and key encoding (its own libghostty-vt) | PTYs, plus a libghostty-vt mirror for reattaching |
| the LSP client; drawing agent threads | language servers (tunnelled as raw bytes); ACP agents and their threads |
| | the workspace layout (`layout.toml`) |

**Typing stays local.** Editing happens in the client's editor, so on a remote host latency
affects saves, git and language-server replies, never keystrokes. **Paths are server paths:** the
client never touches the project's disk.

### Key technology choices

| Concern | Choice | Notes (spec) |
|---|---|---|
| UI | [GPUI](https://www.gpui.rs/) (`gpui-pre` 0.3.15) + GPUI Kit 0.12 | Metal on macOS. Versions pinned exactly. Shaders compiled at runtime (2.2) |
| Client / server | `scry-proto` | `u32` length + kind byte frames, at most 64 MiB. Control messages are JSON; terminal output and LSP / agent bytes go raw. A protocol version check in the handshake (client-server.md 4) |
| Remote | `ssh -T -o BatchMode=yes`, Tailscale | SSH uses your config and agent. The Tailscale listener binds only Tailscale addresses and checks each peer with `tailscale whois` (client-server.md 6) |
| Git | the `git` CLI | `status --porcelain=v2 -z`, `show`, `ls-files`, `log`, … Paths always `--literal-pathspecs`. Read-only calls avoid taking `index.lock` (2.3) |
| Watching | `notify` + `notify-debouncer-full` | ~100 ms debounce on work tree and git dir. Ignored paths filtered by one `git check-ignore --stdin` per batch (2.4) |
| Diffing | `imara-diff` (histogram) + `similar` | Line diff, then word diff within changed pairs (2.5) |
| Highlighting | tree-sitter 0.26 + `tree-sitter-highlight` | One tree-sitter version shared with GPUI Kit, since it links a native lib (2.6) |
| Terminal | `ghostty-vt` (libghostty-vt 1.0.1) + `portable-pty` | VT parsing, screen and key encoding by Ghostty. Scry draws the cells (2.7) |
| LSP | own client over `lsp-types` 0.97 | Same types as GPUI Kit's editor, so they pass straight through (11.2) |
| Agents | `agent-client-protocol` | JSON-RPC over the agent's stdio, spoken by the server (14.1) |
| Config / session | `serde` + `toml` | Written atomically (3.4, 3.5) |

### Data flow: a change on disk becoming a diff on screen

```
 file saved by you / an agent
        │
        ▼
 server   watcher.rs   notify ─► debounce ~100 ms ─► drop gitignored paths
                       ─► keep only index/HEAD/refs/merge state in .git ─► changed paths
        │  watch event over the link
        ▼
 client   project.rs   coalesces queued events ─► refresh()
        │  Backend request
        ▼
 server   status.rs    git status --porcelain=v2 -z --branch ─► Status { branch, groups, counts }
        │
        ▼
 client   project.rs   updates FileList / Explorer / switcher badge, flashes changed rows,
                       reloads open diffs, the gutter's index text and clean file panes
        │  Backend request
        ▼
 server   content.rs   both sides of the change (HEAD / index / work tree / commit)
        │
        ▼
 client   diff.rs      FileDiff: hunks ─► rows (side-by-side or inline) ─► word highlights
          highlight.rs whole-file tree-sitter spans for each side
          diff_view.rs draws the visible rows only (virtualized element)
```

Actions run the other way. A click on **stage** sends a request through `Backend`, the server
runs `ops.rs`, and the client then calls `refresh()`. Commits, pushes and Generate Commit Message
work the same way, and their errors surface in a dialog or the status bar.

### Concurrency model
- GPUI is single-threaded for UI state. Entities (`Workspace`, `Project`, views) are mutated only
  on the main thread
- Anything slow (requests to the server, diffing, highlighting, Markdown reparse) runs with
  `cx.background_executor().spawn(...)` and posts its result back with `cx.spawn`. Task handles
  stored on the entity (`_diff_task`, `_watch_task`, …) cancel stale work automatically when they
  are replaced
- On the server, requests that run git or touch the disk get their own thread, so a slow one
  doesn't hold up the rest. Buffers, terminals, tunnels and the layout are answered in order
- Each terminal's PTY is read on a server thread that feeds the libghostty-vt mirror and the
  client. Output has flow control: past 2 MB queued for a connection the PTY pauses, as on a
  slow serial line
- Language servers run on the server and belong to a connection. Their stdio is tunnelled as
  raw frames; `lsp/client.rs` runs on the client side
- Agents run on the server and belong to it, not to a connection: it speaks ACP, keeps each
  thread's transcript and sends every change to the clients attached to it, so a turn goes on
  with the window closed

### Links and reconnecting
- `hosts.rs` keeps one link per host: the local daemon and each SSH or Tailscale host, connected
  on first use and shared by all that host's projects
- `link.rs` pings every 10 seconds and drops a connection that has been silent for 30. It then
  reconnects after 1 second, doubling up to every 30, restarting the local daemon if needed
- When the link is back, terminals reattach from the server's snapshot, and each project restarts
  its watcher, refreshes, resends unsaved text and restarts its language servers

### Single instance, session and layout
- `ipc.rs` claims the hand-off socket at startup. If another Scry window process owns it, the
  paths are sent one per line and the process exits. A stale socket left by a crash is replaced
- The client connects to `server.sock`, starting the daemon (`scry --server-daemon`, its own
  process group) if nothing answers
- `Workspace` snapshots the layout on every change and saves it half a second later (and on
  close) to the local server, which writes `layout.toml`. The session file keeps the window and
  the open hosts. Diff panes are not saved because they follow the live status

### Extensions and the vim engine
Extensions are WebAssembly components (spec Article 13). `scry-ext` compiles them with wasmtime
(cached in `~/Library/Caches/scry/extensions/`), runs each call with an instruction budget, and
gives them the view they're called for as a *surface* (`app/extensions.rs`, `FileEditor`,
`DiffView`): its lines, selections, typing on or off, the clipboard and the status bar. Commands
they ask for (`editor.save`, `diff.next-change`, …) run after the call; manifest key bindings
are bound under an `ext_<id>` flag on the window's root, so they switch off with the extension.

Vim is one: `extensions/vim/src/engine.rs` and `engine/edit.rs` are the UI-free engine (keys and
a `Buffer` in, `Effect`s out), and `extensions/vim/src/lib.rs` turns its effects into API calls.
`scry-ext`'s build script builds it for `wasm32-wasip2` and the app embeds it. In file panes the
editor's keystroke interceptor hands keys to it before the editor's own bindings, and typing is
off outside Insert mode.

### Language servers
`lsp/servers.rs` runs on the project's server and picks a server per language from
`config.toml`, then PATH (including `~/.cargo/bin`, `~/go/bin` and Homebrew, probing that the
binary actually runs), then servers bundled inside installed VS Code / Insiders / Cursor
extensions. `app/lsp.rs` keeps one server per project and language, syncs full text (debounced,
and flushed before each request), converts positions between UTF-8 / 16 / 32, and plugs
completion, hover and definition providers into GPUI Kit's editor.

### Agent panel
`scry-core/src/agents.rs` finds the built-in agents and reads `[[agents]]`. The server
(`scry-server/src/threads.rs`, `acp.rs`) starts the chosen agent in the thread's folder, speaks
ACP to it, serves `fs/read_text_file` / `fs/write_text_file` from the unsaved buffers it holds,
and keeps each thread in `threads/<id>.json`. Each change to a thread is a
`scry-core/src/transcript.rs` `Change` that the server applies and sends to attached clients,
which apply the same one. Commands an agent runs through ACP's `terminal/*` run in server
terminals that belong to its thread; the panel shows their last lines live in the tool call (a
read-only `TerminalView`), with Open in Pane for the whole terminal. `agent_panel.rs` draws the threads, the prompt box with `@` and `/`
completion, and the plan approval flow; the layout keeps which threads a project shows. Without
a daemon the app runs the same server in-process.

---

## Project layout

```
Cargo.toml               workspace, pinned GPUI / GPUI Kit, build profiles
rust-toolchain.toml      Rust 1.100.1
specs/scry.md            the specification (the source of truth)
specs/client-server.md   client / server split: detach, attach, remote
scripts/
  bundle.sh              build/Scry.app with servers (--install copies it to /Applications)
  install-cli.sh         link `scry` onto PATH
  make-icon.swift        draws the 1024 px app icon
  gen-file-icons.py      bundles VS Code's "Modern" file icons and writes the lookup table
crates/
  scry-core/src/
    git.rs               finding and running git
    repository.rs        a work tree: root, HEAD, status, contents
    status.rs            porcelain v2 parsing, grouping, counts, branch ahead / behind
    content.rs           the two sides of a change; binary / too-large detection
    diff.rs              line + word diff, rows, folding, gutter line changes
    highlight.rs         tree-sitter highlighting into per-line spans
    watcher.rs           debounced file watching with gitignore filtering
    ops.rs               stage, unstage, discard, commit, amend, push
    graph.rs             commit history, lanes, commit files
    files.rs             Explorer file list (tracked, untracked, ignored)
    file_ops.rs          create / rename / move / copy / trash, read and atomic write
    filter.rs            Source Control filter (text / glob)
    pty.rs               PTY spawn, reader thread, foreground process and cwd
    commit_message.rs    Generate Commit Message input and command
    programs.rs          finding programs with Finder's short PATH
    config.rs            config.toml parsing, validation, watching
    session.rs           session.toml and the layout
    transcript.rs        an agent thread's transcript and the changes to it
    servers.rs           servers.toml: saved servers and recent folders
    ipc.rs               single-instance socket
    markdown.rs          top-level Markdown blocks for the preview
    agents.rs            built-in and configured ACP agents
    vim.rs, vim/edit.rs  vim engine
    lsp/                 client, transport, server discovery, positions
  scry-proto/src/        messages, framing, protocol version
  scry-server/
    src/lib.rs           the daemon: state, requests, buffers, tunnels, idle exit
    src/threads.rs       agent threads: transcripts, kept threads, files for agents
    src/acp.rs           the ACP connection to one agent process
    src/terminal.rs      server-side terminals and their libghostty-vt mirrors
    src/launch.rs        starting the daemon, the --stdio relay
    src/tailscale.rs     the Tailscale listener, whois check, install-service
    src/main.rs          the `scry-server` binary for remote hosts
    tests/               server, stdio, ssh and tailscale tests
  scry-app/src/
    main.rs              args, single instance, daemon start, menus, window
    workspace.rs         window, title bar, projects, layout saving
    project_switcher.rs  the title bar's project list
    tab_strip.rs         a project's tabs in the title bar
    card_tabs.rs         tab and pill geometry shared by the title bar
    project.rs           one project: panes, status bar, refresh, actions
    editor_groups.rs     a tab's split tree, floating and zoomed panes
    editor_area.rs       opening, replacing and closing pane items
    motion.rs            pane and tab animation
    backend.rs           a project's handle to its server (or in-process)
    connection.rs        one server connection: requests, events, tunnels
    link.rs              a host's link: heartbeat, reconnect, backoff
    hosts.rs             the app's links, one per host
    server_picker.rs     Open Remote…
    file_list.rs         Source Control list + commit box
    graph_view.rs        drawing the commit graph
    explorer.rs          file explorer tree
    diff_view.rs         the diff editor element
    file_editor.rs       file panes: GPUI Kit editor + vim + gutter + preview
    markdown_highlight.rs, markdown_preview.rs
    lsp.rs, completion.rs, hover.rs
    agent_panel.rs       the agent panel: threads, prompt box, plans
    quick_open.rs        ⌘P
    terminal.rs          terminal panes
    nerd_font.rs, nerd_font_table.rs     Ghostty's Nerd Font icon placement
    process_icons.rs, process_icons_table.rs   program logos for terminals
    text_input.rs        single-line input (filter, commit message, rename)
    native_menu.rs       macOS NSMenu context menu
    actions.rs           actions and default key bindings
    theme.rs, settings.rs, icons.rs, file_icons_table.rs
  scry-app/assets/       Codicons, file icons, process icons, fonts, app icon
```

---

## Development

- **Spec first.** Add or change the section in [`specs/scry.md`](specs/scry.md) (or
  [`specs/client-server.md`](specs/client-server.md)), then the code. Reference the section in
  code comments (`// spec 6.4`). Unbuilt work is marked **Planned**
- **Put logic in `scry-core`** whenever it doesn't need GPUI, and unit-test it there
  (`cargo test -p scry-core`)
- **Go through `Backend`.** Views never touch the disk or start processes themselves. A new
  server call is a `scry-proto` message, a handler in `scry-server`, and a `Backend` method with
  both the socket and in-process paths. Bump `PROTOCOL_VERSION` when messages change
- **Never block the UI thread.** Requests, disk and diffing belong on the background executor
- **Restart the dev server after a rebuild** with `scry --kill-server`. An older daemon keeps
  running otherwise (client-server.md 5.3)
- **Debug builds are fast enough.** Dependencies build at `opt-level = 3` and Scry at `1`, so
  scrolling stays smooth without a release build
- **GPUI is pre-1.0.** `gpui-pre`, `gpui-kit` and `ghostty-vt` are pinned with `=`. Upgrade
  them deliberately and together
- **Regenerate the file icons** with `scripts/gen-file-icons.py` (it needs a VS Code checkout)

---

## Design constraints

From spec 1.3:

- Native desktop app with a GPU-rendered UI. **No** webview, Electron, Tauri, HTML/CSS/JS or
  Monaco
- **No GPL dependencies**, so nothing from Zed's `editor`, `vim` or `terminal` crates. GPUI
  itself is Apache-2.0, and Scry has its own vim engine
- Lightweight: small binary, near 0% CPU when idle, fast startup
- macOS first, with code kept portable for Linux and Windows. The server runs on macOS and Linux
  x86_64

---

## Third-party assets and licences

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
