# Architecture

How Scry is put together, for anyone working on its code. For using Scry, see the
[user guide](user-guide.md). For building and contributing, see [CONTRIBUTING.md](../CONTRIBUTING.md).

- [Overview](#overview)
- [Built with](#built-with)
- [Design constraints](#design-constraints)

---

## Overview

Scry is a client and a server. The window (the client) draws everything and handles input. A
server owns everything that touches the project's disk or runs a process. Locally the server is
a background daemon; remotely it is the same code on another machine. It is a Cargo workspace
of six crates (the diagram shows the main three):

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
- **`scry-ext`** is the extension host: WebAssembly components on wasmtime,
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

| Concern | Choice | Notes |
|---|---|---|
| UI | [GPUI](https://www.gpui.rs/) (`gpui-pre` 0.3.15) + GPUI Kit 0.12 | Metal on macOS. Versions pinned exactly. Shaders compiled at runtime |
| Client / server | `scry-proto` | `u32` length + kind byte frames, at most 64 MiB. Control messages are JSON; terminal output and LSP / agent bytes go raw. A protocol version check in the handshake |
| Remote | `ssh -T -o BatchMode=yes`, Tailscale | SSH uses your config and agent. The Tailscale listener binds only Tailscale addresses and checks each peer with `tailscale whois` |
| Git | the `git` CLI | `status --porcelain=v2 -z`, `show`, `ls-files`, `log`, … Paths always `--literal-pathspecs`. Read-only calls avoid taking `index.lock` |
| Watching | `notify` + `notify-debouncer-full` | ~100 ms debounce on work tree and git dir. Ignored paths filtered by one `git check-ignore --stdin` per batch |
| Diffing | `imara-diff` (histogram) + `similar` | Line diff, then word diff within changed pairs |
| Highlighting | tree-sitter 0.26 + `tree-sitter-highlight` | One tree-sitter version shared with GPUI Kit, since it links a native lib |
| Terminal | `ghostty-vt` (libghostty-vt 1.0.1) + `portable-pty` | VT parsing, screen and key encoding by Ghostty. Scry draws the cells |
| LSP | own client over `lsp-types` 0.97 | Same types as GPUI Kit's editor, so they pass straight through |
| Agents | `agent-client-protocol` | JSON-RPC over the agent's stdio, spoken by the server |
| Config / session | `serde` + `toml` | Written atomically |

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
Extensions are WebAssembly components. `scry-ext` compiles them with wasmtime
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

The panel is turned off for now (`AGENT_PANEL` in `agent_panel.rs`); agents run in terminals.
Its code is kept, and works as follows.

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

## Built with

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

---

## Design constraints

- Native desktop app with a GPU-rendered UI. **No** webview, Electron, Tauri, HTML/CSS/JS or
  Monaco
- **No GPL dependencies**, so nothing from Zed's `editor`, `vim` or `terminal` crates. GPUI
  itself is Apache-2.0, and Scry has its own vim engine
- Lightweight: small binary, near 0% CPU when idle, fast startup
- macOS first, with code kept portable for Linux and Windows. The server runs on macOS and Linux
  x86_64
