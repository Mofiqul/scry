# Scry

A lightweight, native code editor for working with AI coding agents. It is built to replace VS Code.

Scry keeps the parts of VS Code you use every day and drops the Electron weight. You get tabbed
file editing with language servers, an Explorer, Quick Open, Source Control with live diffs, and
an integrated terminal. It all runs in one GPU-rendered native window with no web technology. It
starts fast, sits near 0% CPU when idle, and keeps every open project alive in its own tab.

Scry is designed for how code gets written now. Your agent (`claude`, `codex`, `aider`, …) runs in
the terminal beside your code. Every change it makes appears in the Explorer, Source Control and
diff views the moment it lands on disk. You read, edit, stage and commit without leaving the
window, and with full vim mode if you want it.

![Scry: Explorer, a side-by-side diff and an agent terminal in one window](docs/screenshot1.png)

### Coming from VS Code

- **Same look and keys.** VS Code's 2026 themes, Codicons and file icons, and its default
  shortcuts (⌘P, ⌘B, F12, F2, ⌘., ⇧⌘E, ⌃⇧G, …)
- **Same language servers.** Scry runs the native servers already bundled in your installed VS
  Code or Cursor extensions, or any server on PATH. Nothing is downloaded
- **Extensions are coming** (spec Article 13). Until then, the features you'd install an
  extension for are built in
- **Still to come.** Split editors (spec 9.8) and other features marked **Planned** in the spec

### Built with

Scry stands on these open-source projects:

- **[GPUI](https://www.gpui.rs/)** (`gpui-pre`): Zed's GPU-accelerated UI framework, drawn with
  Metal on macOS. Every pixel of Scry's window goes through it
- **[GPUI Kit](https://github.com/longbridge/gpui-component)** (Longbridge): the component
  library on top of GPUI, including the code editor that Scry's file tabs are built on
- **[libghostty-vt](https://ghostty.org/)** (`ghostty-vt`): Ghostty's terminal core, which parses
  the agent terminal's output and encodes its keys
- **[portable-pty](https://github.com/wezterm/wezterm/tree/main/pty)** (WezTerm): the
  pseudo-terminal your shell and agents run in
- **[tree-sitter](https://tree-sitter.github.io/)** with `tree-sitter-highlight`: syntax
  highlighting in the editor and on both sides of every diff
- **[imara-diff](https://github.com/pascalkuthe/imara-diff)** and
  **[similar](https://github.com/mitsuhiko/similar)**: line diffs (histogram) and word-level
  diffs within changed lines
- **[notify](https://github.com/notify-rs/notify)** with `notify-debouncer-full`: FSEvents file
  watching behind the live updates
- **[lsp-types](https://github.com/gluon-lang/lsp-types)**: the protocol types for Scry's own
  language-server client, shared with GPUI Kit's editor
- **[serde](https://serde.rs/)** and **[toml](https://github.com/toml-rs/toml)**: config and
  session files
- **[objc2](https://github.com/madsmtm/objc2)**: native macOS menus
- **[trash](https://github.com/Byron/trash-rs)**: sending deleted files to the Trash
- **[VS Code Codicons](https://github.com/microsoft/vscode-codicons)** and VS Code's file icons and
  2026 themes: the look

> The full behaviour is defined in [`specs/scry.md`](specs/scry.md), which is split into
> numbered articles and sections. Code comments cite it as `spec 9.4` and so on. **Update the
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

### Editor (spec Articles 9–11)
- Tabbed file editor built on GPUI Kit's code editor: preview tabs, atomic saves, reload when the
  file changes on disk, soft wrap
- Tree-sitter highlighting for Rust, JS/JSX, TS/TSX, Python, Go, JSON, TOML, YAML, Bash, CSS,
  HTML, C and Markdown
- **Git gutter**: added / modified / deleted marks against the index, updated as you type
- **Quick Open** (⌘P): fuzzy file search, recent files, `:line`, `@symbol`, and pasted paths
- **Markdown preview**, in place (⌘⇧V) or to the side (⌘K V), with two-way scroll sync
- **Copy location** (⌥⌘C) copies `file.rs:10` or `file.rs:10-14`, ready to paste into an agent
- Native macOS right-click menu with shortcuts
- **Language servers**: diagnostics, completion (VS Code-style suggest widget), hover cards, go
  to definition, document symbols, code actions and rename across files. Servers are found on
  PATH or inside installed VS Code / Cursor extensions, and nothing is ever downloaded
- **Vim mode** (Scry's own engine): motions, operators, text objects, registers, `.` repeat,
  Visual / Visual Line / Visual Block, ex commands (`:w`, `:e`, `:s`, `:rename`, …), and
  Neovim's LSP keys (`gd`, `K`, `grn`, `gra`)

### Source Control (spec Article 6)
- Changed files grouped like VS Code: **Staged Changes / Changes / Merge Changes**, with
  status letters (M, A, D, R, U, C) in the 2026 theme's git colours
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
- Git decorations on files and folders, compacted single-child folders, and indent guides
- Context menu: new file / folder, rename inline, cut / copy / paste, delete to Trash, reveal in
  Finder, and copy path
- Drag and drop within the tree (moves) and from Finder (copies)

### Agent terminal (spec Article 12)
- A tabbed terminal per project, running in the repo root. Use it for `claude`, `codex`, `aider`,
  or a plain shell
- Powered by **libghostty-vt** (Ghostty's terminal core): full colour, mouse reporting,
  scrollback, the Kitty keyboard protocol and bracketed paste
- Tab titles follow the foreground process (`zsh`, `claude`, `cargo`, …)
- Optional `agent_command` runs your agent in the first terminal automatically

### Application (spec Article 3)
- **One window, many projects**: each repo gets a project tab with its own panes, editors and
  terminals, all kept alive in the background
- **Single instance**: `scry <path>` hands the path to the running app over a Unix socket
- **Session restore**: tabs, layout, open files and the window position come back on relaunch
- Light / dark themes from VS Code's "2026" themes, following the OS appearance

---

## Getting started

### Requirements
- **macOS** (the first platform; the code is kept portable for Linux and Windows)
- **Rust 1.100.1**. [`rust-toolchain.toml`](rust-toolchain.toml) pins it, so `rustup` installs
  it automatically
- **git** on PATH. Apple's `/usr/bin/git` shim is swapped for the real Xcode git automatically
- Network access on the first build, to download Ghostty's prebuilt `libghostty-vt` (checked
  against pinned SHA-256s). Neither Zig nor Xcode's Metal toolchain is needed

### Run from source

```sh
cargo run -p scry-app -- /path/to/repo   # debug build (deps optimized, so it's smooth)
cargo test                               # unit tests (mostly scry-core)
```

Debug builds run as a **separate instance** from an installed Scry, with their own socket and
session file and a `DEV` badge in the title bar. That way you can develop Scry while using Scry
(spec 3.3).

### Build and install the app

```sh
scripts/bundle.sh             # builds build/Scry.app (release, icon, Info.plist, ad-hoc signed)
scripts/bundle.sh --install   # ...and copies it to /Applications
scripts/install-cli.sh        # links `scry` into /usr/local/bin
```

---

## Usage

```sh
scry                    # open Scry (restores the last session)
scry ~/code/api .       # open each path as a project tab (or focus it if already open)
scry --new-instance .   # a throwaway window: no hand-off, no session read or written
```

You can also open projects with ⌘T / ⌘O, the `+` in the title bar, by dropping a folder on the
window or Dock icon, or with Finder's **Open With → Scry**.

---

## Configuration

`~/.config/scry/config.toml`. Every key is optional. The file is watched, so saving applies the
settings at once, and a broken save keeps the current settings and shows the error.

```toml
vim_mode = true                       # vim keys everywhere except the terminal
soft_wrap = true                      # wrap long lines in file tabs
agent_command = "claude"              # run in the first agent terminal
commit_message_command = "claude -p"  # Generate Commit Message (default if `claude` is on PATH)

ui_font = "SF Pro"                    # sidebar, tabs, status bar (default: system font)
code_font = "Menlo"                   # diff, editor, terminal
code_font_size = 12                   # 8–32
terminal_font_size = 12               # 8–32

[lsp.rust]                            # override, add or disable a language server
command = "rust-analyzer"
args = []
enabled = true
```

Files under `~/.config/scry/`:

| File | Purpose |
|---|---|
| `config.toml` | settings (above) |
| `session.toml` / `session-dev.toml` | open tabs, layout, files and window position (release / debug) |
| `scry.sock` / `scry-dev.sock` | single-instance socket (release / debug) |

---

## Keyboard shortcuts

A selection. The spec lists them all.

| Keys | Action |
|---|---|
| ⌘T / ⌘O | open a project in a new tab |
| ⌘1…⌘9, ⌘⇧] / ⌘⇧[ | switch project tab |
| ⌘W | close editor tab (then the project tab) |
| ⌘B / ⌥⌘B | toggle left pane / agent pane |
| ⇧⌘E / ⌃⇧G | Explorer / Source Control |
| ⌘P | Quick Open |
| ⌘E | open the diff's file at the current line |
| F7 / ⇧F7 | next / previous change |
| ⌃⌘1 / ⌃⌘2 | side-by-side / inline diff |
| ⌘Enter | commit |
| Space / ⌘⌫ | stage (or unstage) / discard selected |
| ⌘S, ⌃Tab | save, cycle editor tabs |
| ⌥⌘C | copy `file:line` |
| F12 / F2 / ⌘. | go to definition / rename / code actions |
| ⌘K V, ⌘⇧V | Markdown preview to the side / in place |
| ⌘\` | toggle focus between terminal and file list |

---

## Architecture

### Overview

Scry is a Cargo workspace with two crates and a strict split between them:

```
┌───────────────────────────────────────────────────────────────────────────┐
│ scry-app  (GPUI application: everything you see)                          │
│                                                                           │
│  main.rs ── Workspace (window, title bar, project tabs, session save)     │
│                 └── Project (one per tab)                                 │
│                       ├── left card:   FileList (SCM) · Explorer · Graph  │
│                       ├── middle card: EditorArea                         │
│                       │                 ├── DiffView (custom element)     │
│                       │                 └── FileEditor (GPUI Kit editor   │
│                       │                      + vim + LSP + gutter)        │
│                       ├── right card:  TerminalView (libghostty-vt + PTY) │
│                       └── status bar                                      │
│  globals: Theme · Settings · key bindings (actions.rs)                    │
└──────────────────────────────┬────────────────────────────────────────────┘
                               │ plain Rust calls, run on GPUI's background executor
┌──────────────────────────────▼────────────────────────────────────────────┐
│ scry-core  (no UI, unit-tested)                                           │
│  git · repository · status · content · diff · highlight · watcher · ops   │
│  graph · files · filter · config · session · ipc · vim · lsp · markdown   │
│  commit_message · programs                                                │
└──────────────────────────────┬────────────────────────────────────────────┘
                               │
          git CLI · FSEvents (notify) · language servers (stdio) · $SHELL (PTY)
```

**`scry-core`** holds every piece of logic that can be tested without a window: running git,
parsing status, computing diffs, highlighting, watching, the vim engine, and the LSP client.
**`scry-app`** owns the views, input, layout and drawing, and calls into the core from background
tasks so the UI thread never blocks on git or disk.

### Key technology choices

| Concern | Choice | Notes (spec) |
|---|---|---|
| UI | [GPUI](https://www.gpui.rs/) (`gpui-pre` 0.3.15) + GPUI Kit 0.12 | Metal on macOS. Versions pinned exactly. Shaders compiled at runtime (2.2) |
| Git | the `git` CLI | `status --porcelain=v2 -z`, `show`, `ls-files`, `log`, … Paths always `--literal-pathspecs`. Read-only calls avoid taking `index.lock` (2.3) |
| Watching | `notify` + `notify-debouncer-full` | ~100 ms debounce on work tree and git dir. Ignored paths filtered by one `git check-ignore --stdin` per batch (2.4) |
| Diffing | `imara-diff` (histogram) + `similar` | Line diff, then word diff within changed pairs (2.5) |
| Highlighting | tree-sitter 0.26 + `tree-sitter-highlight` | One tree-sitter version shared with GPUI Kit, since it links a native lib (2.6) |
| Terminal | `ghostty-vt` (libghostty-vt 1.0.1) + `portable-pty` | VT parsing, screen and key encoding by Ghostty. Scry draws the cells (2.7) |
| LSP | own client over `lsp-types` 0.97 | Same types as GPUI Kit's editor, so they pass straight through (11.2) |
| Config / session | `serde` + `toml` | Written atomically (3.4, 3.5) |

### Data flow: a change on disk becoming a diff on screen

```
 file saved by you / an agent
        │
        ▼
 watcher.rs   notify (FSEvents) ─► debounce ~100 ms ─► drop gitignored paths
              ─► keep only index/HEAD/refs/merge state in .git ─► WatchEvent::Changed(paths)
        │  (futures mpsc channel)
        ▼
 project.rs   coalesces queued events ─► refresh()
        │  background executor
        ▼
 status.rs    git status --porcelain=v2 -z --branch ─► Status { branch, groups, counts }
        │
        ▼
 project.rs   updates FileList / Explorer / tab badge, flashes changed rows,
              reloads the open diff and the gutter's index text, reloads clean file tabs
        │  background executor
        ▼
 content.rs   both sides of the change (HEAD / index / work tree / commit)
 diff.rs      FileDiff: hunks ─► rows (side-by-side or inline) ─► word highlights
 highlight.rs whole-file tree-sitter spans for each side
        │
        ▼
 diff_view.rs draws the visible rows only (virtualized element)
```

Actions run the other way. A click on **stage** calls `ops.rs` on the background executor and
then triggers `refresh()`. Commits, pushes and Generate Commit Message work the same way, and
their errors surface in a dialog or the status bar.

### Concurrency model
- GPUI is single-threaded for UI state. Entities (`Workspace`, `Project`, views) are mutated only
  on the main thread
- Anything slow (git, file reads, diffing, highlighting, Markdown reparse, file operations) runs
  with `cx.background_executor().spawn(...)` and posts its result back with `cx.spawn`. Task
  handles stored on the entity (`_diff_task`, `_watch_task`, …) cancel stale work automatically
  when they are replaced
- Language servers run as child processes. `lsp/client.rs` reads their stdout on a background
  thread, matches responses by id, and forwards notifications (diagnostics, progress,
  `workspace/applyEdit`) as `ServerEvent`s
- The terminal reads its PTY on a background thread and feeds libghostty-vt. The view redraws
  from the engine's render state

### Single instance and session
- `ipc.rs` claims a Unix socket at startup. If another Scry already owns it, the paths are sent
  one per line and the process exits. A stale socket left by a crash is replaced
- `Workspace` snapshots a `Session` on every change, saves it half a second later (and on close),
  and writes it atomically. Diff tabs are not saved because they follow the live status

### Vim engine
`scry-core/src/vim.rs` and `vim/edit.rs` are UI-free. A view feeds in keys and a `Buffer`, and
gets back `Effect`s (move the cursor, select, yank, apply an edit as one undo step, run an ex
command, …). The same engine drives the read-only diff view, the lists and editable file tabs. In
file tabs a keystroke interceptor runs before the editor's own bindings, and the editor is
read-only outside Insert mode.

### Language servers
`lsp/servers.rs` picks a server per language from `config.toml`, then PATH (including
`~/.cargo/bin`, `~/go/bin` and Homebrew, probing that the binary actually runs), then servers
bundled inside installed VS Code / Insiders / Cursor extensions. `app/lsp.rs` keeps one server
per project and language, syncs full text (debounced, and flushed before each request), converts
positions between UTF-8 / 16 / 32, and plugs completion, hover and definition providers into
GPUI Kit's editor.

---

## Project layout

```
Cargo.toml               workspace, pinned GPUI / GPUI Kit, build profiles
rust-toolchain.toml      Rust 1.100.1
specs/scry.md            the specification (the source of truth)
specs/client-server.md   client / server split: detach, attach, remote (Planned)
scripts/
  bundle.sh              build/Scry.app (--install copies it to /Applications)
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
    filter.rs            Source Control filter (text / glob)
    commit_message.rs    Generate Commit Message input and command
    programs.rs          finding programs with Finder's short PATH
    config.rs            config.toml parsing, validation, watching
    session.rs           session.toml
    ipc.rs               single-instance socket
    markdown.rs          top-level Markdown blocks for the preview
    vim.rs, vim/edit.rs  vim engine
    lsp/                 client, transport, server discovery, positions
  scry-app/src/
    main.rs              args, single instance, menus, window
    workspace.rs         window, title bar, project tabs, session saving
    tab_strip.rs         project tabs in the title bar
    card_tabs.rs         VS Code tab bar geometry shared by every card
    project.rs           one project tab: panes, status bar, refresh, actions
    file_list.rs         Source Control list + commit box
    graph_view.rs        drawing the commit graph
    explorer.rs          file explorer tree
    file_ops.rs          create / rename / move / copy / trash
    editor_area.rs       editor tabs (preview / kept, open / close)
    diff_view.rs         the diff editor element
    file_editor.rs       file tabs: GPUI Kit editor + vim + gutter + preview
    markdown_highlight.rs, markdown_preview.rs
    lsp.rs, completion.rs, hover.rs
    quick_open.rs        ⌘P
    terminal.rs          agent terminal
    text_input.rs        single-line input (filter, commit message, rename)
    native_menu.rs       macOS NSMenu context menu
    actions.rs           actions and default key bindings
    theme.rs, settings.rs, icons.rs, file_icons_table.rs
  scry-app/assets/       Codicons, file icons, app icon
```

---

## Development

- **Spec first.** Add or change the section in [`specs/scry.md`](specs/scry.md), then the
  code. Reference the section in code comments (`// spec 6.4`). Unbuilt work is marked
  **Planned** (for example, 9.8 split editors)
- **Put logic in `scry-core`** whenever it doesn't need GPUI, and unit-test it there
  (`cargo test -p scry-core`)
- **Never block the UI thread.** Git, disk and diffing belong on the background executor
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
- macOS first, with code kept portable for Linux and Windows

---

## Third-party assets and licences

| Component | Licence |
|---|---|
| GPUI (`gpui-pre`), GPUI Kit (Longbridge) | Apache-2.0 |
| libghostty-vt / `ghostty-vt` | MIT |
| `portable-pty` (WezTerm) | MIT |
| VS Code Codicons (`assets/icons/`) | CC-BY-4.0 |
| VS Code "Modern" file icons, 2026 theme colours | MIT |
| tree-sitter and grammars | MIT |
