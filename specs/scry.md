# Scry — Specification

Scry is a lightweight, native, terminal-centric code editor for working with AI coding agents,
built to replace VS Code. A project opens on a terminal; like tmux or iTerm, the title bar holds
the project's tabs, each tab a layout of panes split both ways, each pane one terminal, file or
diff, and the Explorer follows the focused terminal's folder. It keeps the VS Code features used every day: file editing with
language servers and vim mode, an Explorer, Quick Open, and Source Control with live side-by-side
and inline diffs. Every change, made by you or an agent, shows up the moment it lands on disk. All
of it runs in one GPU-rendered native window with no web technology.

**How to read this spec.** It is split into articles (`## Article N`) and numbered sections
(`### N.M`). Refer to a rule by its number, e.g. "9.4 Quick Open"; code comments do the same
(`spec 9.4`). New features get a section in the article they belong to; work not built yet is
marked **Planned**. Update the spec before the code.

## Contents

- [Article 1 — Product](#article-1--product)
  - [1.1 Purpose](#11-purpose)
  - [1.2 Goals](#12-goals)
  - [1.3 Constraints](#13-constraints)
- [Article 2 — Architecture](#article-2--architecture)
  - [2.1 Crates](#21-crates)
  - [2.2 UI toolkit](#22-ui-toolkit)
  - [2.3 Git](#23-git)
  - [2.4 File watching](#24-file-watching)
  - [2.5 Diffing](#25-diffing)
  - [2.6 Syntax highlighting](#26-syntax-highlighting)
  - [2.7 Terminal engine](#27-terminal-engine)
  - [2.8 Packaging](#28-packaging)
- [Article 3 — Application](#article-3--application)
  - [3.1 Projects](#31-projects)
  - [3.2 CLI and single instance](#32-cli-and-single-instance)
  - [3.3 Developing Scry with Scry](#33-developing-scry-with-scry)
  - [3.4 Session](#34-session)
  - [3.5 Configuration](#35-configuration)
- [Article 4 — Look and feel](#article-4--look-and-feel)
  - [4.1 UI mockup](#41-ui-mockup)
  - [4.2 Theme, fonts, icons](#42-theme-fonts-icons)
  - [4.3 Window and panes](#43-window-and-panes)
  - [4.4 Title bar](#44-title-bar)
  - [4.5 Project switcher and tabs](#45-project-switcher-and-tabs)
  - [4.6 Side cards](#46-side-cards)
  - [4.7 File icons](#47-file-icons)
  - [4.8 Status bar](#48-status-bar)
  - [4.9 Motion](#49-motion)
- [Article 5 — Layout and global keys](#article-5--layout-and-global-keys)
  - [5.1 Project tab keys](#51-project-tab-keys)
  - [5.2 Pane toggles](#52-pane-toggles)
  - [5.3 Focus](#53-focus)
  - [5.4 Resizing and narrow windows](#54-resizing-and-narrow-windows)
- [Article 6 — Source Control](#article-6--source-control)
  - [6.1 Side pane tabs](#61-side-pane-tabs)
  - [6.2 Changes list](#62-changes-list)
  - [6.3 Live updates](#63-live-updates)
  - [6.4 Commit box](#64-commit-box)
  - [6.5 Generate Commit Message](#65-generate-commit-message)
  - [6.6 Stage, unstage, discard](#66-stage-unstage-discard)
  - [6.7 Graph](#67-graph)
- [Article 7 — Explorer](#article-7--explorer)
  - [7.1 Tree](#71-tree)
  - [7.2 Behaviour](#72-behaviour)
- [Article 8 — Diff view](#article-8--diff-view)
  - [8.1 Diff content](#81-diff-content)
  - [8.2 Look](#82-look)
  - [8.3 Navigation](#83-navigation)
- [Article 9 — Editor area](#article-9--editor-area)
  - [9.1 Panes](#91-panes)
  - [9.2 File tabs](#92-file-tabs)
  - [9.3 Copy location](#93-copy-location)
  - [9.4 Quick Open](#94-quick-open)
  - [9.5 Syntax highlighting](#95-syntax-highlighting)
  - [9.6 Markdown preview](#96-markdown-preview)
  - [9.7 Git gutter](#97-git-gutter)
  - [9.8 Tabs and panes](#98-tabs-and-panes)
- [Article 10 — Vim mode](#article-10--vim-mode)
  - [10.1 Scope](#101-scope)
  - [10.2 File list and diff view](#102-file-list-and-diff-view)
  - [10.3 File tabs](#103-file-tabs)
  - [10.4 Visual Block](#104-visual-block)
  - [10.5 Mouse](#105-mouse)
  - [10.6 Ex commands](#106-ex-commands)
  - [10.7 Mode indicator](#107-mode-indicator)
- [Article 11 — Language servers](#article-11--language-servers)
  - [11.1 Finding servers](#111-finding-servers)
  - [11.2 Protocol](#112-protocol)
  - [11.3 Diagnostics](#113-diagnostics)
  - [11.4 Completion](#114-completion)
  - [11.5 Hover](#115-hover)
  - [11.6 Navigation](#116-navigation)
  - [11.7 Code actions and rename](#117-code-actions-and-rename)
  - [11.8 Status bar](#118-status-bar)
- [Article 12 — Terminal](#article-12--terminal)
  - [12.1 Terminals in the editor area](#121-terminals-in-the-editor-area)
  - [12.2 Titles](#122-titles)
  - [12.3 Startup command](#123-startup-command)
  - [12.4 Terminal features](#124-terminal-features)
  - [12.5 Detach](#125-detach)
  - [12.6 Working directory](#126-working-directory)
- [Article 13 — Extensions](#article-13--extensions)
  - [13.1 Packages](#131-packages)
  - [13.2 Isolation](#132-isolation)
  - [13.3 Surfaces (the client API)](#133-surfaces-the-client-api)
  - [13.4 Key bindings](#134-key-bindings)
  - [13.5 Commands](#135-commands)
  - [13.6 Server half — **Planned (with Article 14)**](#136-server-half--planned-with-article-14)
  - [13.7 Configuration](#137-configuration)
- [Article 14 — Agent panel (ACP)](#article-14--agent-panel-acp)
  - [14.1 Agents](#141-agents)
  - [14.2 The panel](#142-the-panel)
  - [14.3 Plans](#143-plans)
  - [14.4 Later](#144-later)

---

## Article 1 — Product

### 1.1 Purpose

Replace VS Code for day-to-day work alongside AI coding agents. The terminal is the centre:
run your agents and shells in terminal tabs, open files and diffs beside them in split editor
groups, watch what they change live, review it as VS Code would show it, then stage and commit it,
all without leaving one lightweight native window. The right pane talks to agents
over the Agent Client Protocol (Article 14); agents also run in terminals.

Features beyond the core come as extensions: WebAssembly components with an API of Scry's own
(Article 13). Vim mode is one, built in. Language servers bundled inside installed VS Code
extensions are used as they are (11.1).

Scry is splitting into a client (the window) and a server (the work), so you can close the window
with your agents still running, reattach later, and work on remote machines over SSH or Tailscale.
The design is in [`client-server.md`](client-server.md). The window talks to a background daemon
that owns terminals, files and unsaved edits (2.1, 3.2), and opens projects on other machines over
SSH or Tailscale (3.2).

### 1.2 Goals

- Look and feel like VS Code: its themes, icons, editor, Explorer and Source Control view
  (Article 4), using the UI mockup layout (4.1), with its default key bindings where they apply;
  tabs are Zed's flat tabs (4.6)
- A VS Code-style editor with tree-sitter highlighting, language servers and full vim mode
  (Articles 9–11)
- Terminal-centric: a project opens on a terminal in the editor area; the title bar's tabs each
  hold panes split both ways, one terminal, file or diff per pane (9.8, Article 12); the Explorer and Source Control
  follow the focused terminal's working directory (12.6)
- List changed files with git status letter and color, grouped as Staged / Changes / Merge
  Changes (6.2)
- Inline and side-by-side diffs with syntax and word-level highlights (Article 8)
- Update live within ~200 ms of a change on disk or in the index (6.3)
- VS Code's source control actions: stage, unstage, discard, commit, amend, push (6.4–6.6)
- One window, many projects, each in a tab, restored on relaunch (3.1, 3.4)
- Agents in terminals, with their plan files beside them and editor context sent to them (12.7);
  the ACP agent panel on the right (Article 14) is set aside
- Detach and attach: closing the window leaves terminals, agents and unsaved edits running; reopening
  brings them back; projects on other machines over SSH ([`client-server.md`](client-server.md))
- Remote projects over SSH and Tailscale SSH, with typing as fast as local (**Planned**)

### 1.3 Constraints

- Native desktop app with a GPU-rendered UI (GPUI: Metal on macOS)
- No web technology: no webview, Electron, Tauri, HTML/CSS/JS, or Monaco
- No GPL dependencies (so no code from Zed's `editor`, `vim` or `terminal` crates; GPUI itself is
  Apache-2.0); Scry has its own vim engine (Article 10)
- Lightweight: small binary, near 0% CPU when idle, fast startup
- macOS first; keep the code portable so Linux and Windows can follow without a rewrite

---

## Article 2 — Architecture

### 2.1 Crates

Rust (stable), Cargo workspace:
- `crates/scry-core`: no UI (git, status, diff, watching, config, session, LSP
  client, file operations, file read and atomic write, the PTY), unit-tested with `cargo test`
- `crates/scry-app`: the GPUI application. It reaches the project's disk and runs processes (git,
  file IO, the watcher, terminals' PTYs, language servers) only through `Backend` (`backend.rs`),
  one per project. `Backend` talks to the daemon over a socket (`connection.rs`), or runs
  `scry-core` in-process (tests, and when the daemon can't start) ([`client-server.md`](client-server.md) 3)
- `crates/scry-proto`: client–server messages and framing
- `crates/scry-ext`: the extension host (Article 13) on wasmtime: manifests, loading, the
  compiled-component cache, call deadlines; the app implements its surfaces
- `crates/scry-ext-api`: the Rust SDK extensions are written with (bindings for `wit/scry-ext.wit`)
- `extensions/vim`: the vim engine (Article 10), a built-in extension built for `wasm32-wasip2`
  by `scry-ext`'s build script (into `target/ext`) and compiled into the app
- `crates/scry-server`: the server, no GPUI: a library the app runs as its local daemon, and the
  `scry-server` binary for remote hosts. It keeps a libghostty-vt mirror of each terminal and
  runs the ACP agents and their threads (client-server.md 4.9)

### 2.2 UI toolkit

GPUI Kit (`gpui-component` 0.12, Longbridge, Apache-2.0) on `gpui-pre` 0.3.15 (a crates.io
snapshot of Zed's GPUI, Apache-2.0), versions pinned exactly. GPUI Kit supplies the code editor
(9.2); Scry draws its own VS Code-style chrome (tabs, cards, lists, diff, terminal, popups),
with GPUI Kit's theme mapped to Scry's colors. The diff view is a custom element drawing only
visible rows (virtualized).

### 2.3 Git

The `git` CLI (`status --porcelain=v2 -z`, `show`, `rev-parse`, `ls-files`, …). The binary is
found once: a git on PATH is used as-is, except Apple's `/usr/bin/git` shim, which is swapped for
the Xcode git it points to (`xcrun --find git`): faster per call, and the shim is occasionally
killed when many start at once. Paths go to git literally (`--literal-pathspecs`).

### 2.4 File watching

`notify` + `notify-debouncer-full` (~100 ms, no file-id cache) on the work tree and the git
directory; gitignored paths filtered with one `git check-ignore --stdin` per batch; in the git
directory only the index, HEAD, refs and merge/rebase state count.

### 2.5 Diffing

`imara-diff` (line, histogram), `similar` (word level within changed line pairs).

### 2.6 Syntax highlighting

tree-sitter + `tree-sitter-highlight` with the 2026 themes' token colors. Bundled grammars:
Rust, JavaScript/JSX, TypeScript/TSX, Python, Go, JSON, TOML, YAML, Bash, CSS, HTML, C, Markdown
(`tree-sitter-md`, the same 0.5 GPUI Kit uses). Other files show uncolored. tree-sitter 0.26, the
same version GPUI Kit's editor uses (tree-sitter links a native library, so the app can hold only
one version).
- Diffs highlight whole files on both sides, in the background with the diff
- Markdown injects its inline grammar (emphasis, code spans, links) and highlights fenced code in
  its language (both injections include child nodes, so the injected parser sees the whole text);
  other injections (e.g. `<script>` in HTML) aren't highlighted yet
- The editor's highlighting: 9.5

### 2.7 Terminal engine

libghostty-vt (Ghostty's terminal core, MIT, stable 1.0 C ABI) via the `ghostty-vt` crate, which
links Ghostty's official prebuilt libghostty-vt 1.0.1 (downloaded at build time from
release.files.ghostty.org and checked against pinned SHA-256s; no Zig needed on macOS).
- VT parsing, screen state, scrollback, key and mouse encoding (incl. the Kitty keyboard protocol)
- PTY: `portable-pty` (MIT, from WezTerm), since libghostty-vt doesn't spawn processes; the PTY,
  its reader thread and the foreground-process lookup live in `scry-core::pty`, run by the server;
  libghostty-vt in the app draws, and a mirror on the server keeps the screen for reattaching
- Scry's own GPUI element draws libghostty-vt's render state
- `TERM=xterm-ghostty` with Ghostty's terminfo; VS Code's terminal ANSI colors
- Known gaps in libghostty-vt today: Kitty graphics and OSC 52 clipboard; not needed for v1

### 2.8 Packaging

`scripts/bundle.sh` builds `build/Scry.app` (release binary, Info.plist, `.icns` from
`crates/scry-app/assets/icon/scry-1024.png`, ad-hoc signature; `--install` copies it to
/Applications). The icon is drawn by `scripts/make-icon.swift`. `scripts/install-cli.sh` links a
`scry` command to the app's binary. The app registers as a folder viewer, so folders can be
dropped on its Dock icon or opened with Finder's "Open With".
- The bundle also carries `scry-server` for `aarch64-apple-darwin`, `x86_64-apple-darwin` and
  `x86_64-unknown-linux-gnu` (`Contents/Resources/servers/`), uploaded to remote hosts on first
  connect; a target whose toolchain is missing (Linux needs Zig) is skipped with a warning
  ([`client-server.md`](client-server.md) 6.2, 6.5)

---

## Article 3 — Application

### 3.1 Projects

A window holds any number of projects, one on screen at a time. A project is a folder (a git
repository or not), its three pane cards, its tabs (9.8) and its status bar. Its folder is where
its first terminal starts; git features follow the repository the Explorer is in (Article 6,
12.6), and are absent outside one.
- Open with the folder picker (⌘O, or "Open Folder…" in the project switcher), drag and drop, the
  Dock icon / Finder's "Open With", or `scry <path>...` (3.2)
- Switch with the project switcher in the title bar (4.5) or ⌃Tab / ⌃⇧Tab
- Each project keeps its own tabs, terminals and layout, alive while you switch
- Launching with no saved projects and no paths opens the current folder (`~` from the Dock)
- A background project shows when its repository changed (4.5)
- Projects are restored on relaunch (3.4)
- Look: 4.5; keys: 5.1

### 3.2 CLI and single instance

- `scry <path>...` opens each path as a tab
- Single instance: a second `scry` sends its paths over a Unix socket (`~/.config/scry/scry.sock`,
  or a short name in the temp folder when that path is too long for a socket) to the running app,
  which opens or focuses the tabs and comes to the front, then exits. A socket left by a crash is
  replaced
- `scry --new-instance` skips the hand-off and keeps no session: a throwaway window that never
  reads or writes the saved tabs
- The window talks to a background daemon on `~/.config/scry/server.sock` (`server-dev.sock` in
  debug builds): the app's own binary run as `scry --server-daemon` (on macOS from a helper bundle inside
  `Scry.app`, so it isn't taken for the app), started on demand. Closing the
  window detaches; **Quit Server** (app menu) or `scry --kill-server` stops it; with no clients,
  terminals or unsaved edits it exits after ten minutes. If it can't be started, the app says so
  and runs in-process. The hand-off above stays as it is, for windows
  ([`client-server.md`](client-server.md) 5)
- `scry ssh://user@host/path` opens a project on another machine over SSH (keys or agent; no
  password prompts), installing the server there on first connect. Its tab shows the host, and
  Reveal in Finder is disabled for it ([`client-server.md`](client-server.md) 6)
- `scry tailscale://machine/path` opens one through the machine's Tailscale listener
  (`scry-server install-service` there), which lets in only that machine's own Tailscale user and
  an allowlist ([`client-server.md`](client-server.md) 6.4)
- **File → Open Remote…** (⌘⇧O) lists saved servers with their status, connects, browses a
  server's folders and opens one; servers can be disconnected or stopped from there
  ([`client-server.md`](client-server.md) 6.6)
- A dropped connection (local or remote) reconnects by itself, retrying with backoff; meanwhile the
  status bar says **Reconnecting to ‹host›…**, and terminals pick up again with their screens
  when it's back ([`client-server.md`](client-server.md) 6A)

### 3.3 Developing Scry with Scry

Debug builds (`cargo run`) are their own instance beside the installed app: socket
`scry-dev.sock` and session `session-dev.toml` (same folder, same `config.toml`), and a `DEV`
badge in the title bar. A second `cargo run` hands off to the dev window, like the release app
does to its own.

### 3.4 Session

`~/.config/scry/session.toml` (TOML, `serde` + `toml`) keeps the open projects, the active
one, and the window position; per project its layout (pane widths, which panes are shown, diff
mode, list or tree view, Explorer or Source Control), its tabs (9.8: per tab the split tree with
its ratios and, per pane, its kept file or its terminal by server id; the focused pane; the active
tab), the Explorer's folder, and Quick Open's recently opened files (9.4).
- Saved half a second after a change and when the window closes; written atomically
- On launch the saved tabs reopen (folders that are gone are skipped), then any paths from the
  command line are added
- Diff panes aren't saved; they follow the live status
- A session from before tabs keeps its split tree as the first tab, each group showing its active
  item; every other item it kept gets a tab of its own (a session from before groups: its file
  tabs, the active one first). Running terminals with no saved place get a tab each
- With the daemon, the layout lives on the server (`layout.toml` beside this file, written by the
  server) along with unsaved edits; this file's tabs are used only when the server has no layout
  yet, or when the daemon can't start ([`client-server.md`](client-server.md) 5.4)

### 3.5 Configuration

`~/.config/scry/config.toml`, watched: saving it applies the settings at once ("Reloaded
config.toml" in the status bar); a broken save keeps the current settings and shows the error.
Unknown keys, wrong types and out-of-range sizes are reported at startup and the defaults used.

| Key | Meaning | Default |
|---|---|---|
| `vim_mode` | vim keys (Article 10); the same as `extensions.vim`, kept for old configs | `true` |
| `[extensions]` | extensions on or off, and their settings (13.7) | built-ins on |
| `soft_wrap` | file tabs wrap long lines at the editor's width, like VS Code's `editor.wordWrap`; applied to open tabs on save | `true` |
| `agent_command` | the project's first terminal's startup command (12.3) | none |
| `commit_message_command` | Generate Commit Message's AI command (6.5) | `claude -p` when on PATH |
| `ui_font` | sidebar, tabs, status bar | the system font |
| `code_font` | diff, editor, terminal, vim command line | Menlo |
| `symbol_font` | the font for icon glyphs the code font lacks (Nerd Font icons in prompts and status lines, 4.2) | Symbols Nerd Font (bundled) |
| `code_font_size`, `terminal_font_size` | 8–32; diff rows and terminal lines scale with them | 12 |
| `terminal_line_spacing` | 1–2; the terminal's row height as a multiple of the font's (Ghostty's `adjust-cell-height = 24%` is 1.24) | 1 |
| `theme` | the colour theme (4.2): a name (`theme = "Scry Dark"`), or `[theme]` with `dark` and `light` to follow the OS appearance | `dark = "Scry Dark"`, `light = "Scry Light"` |
| `animations` | panes and tabs move rather than jump (4.9); off, every change is instant | `true` |
| `font_thicken` | let macOS thicken text strokes (font smoothing), as native apps do; off, text is drawn as Ghostty and iTerm2 draw it. Applies after a restart | `false` |
| `[lsp.<language>]` | `command`, `args`, `enabled` (11.1) | discovered |
| `[[agents]]` | `name`, `command`, `args`, `env`: an ACP agent for the agent panel (14.1); one named like a built-in replaces it | the built-ins found |

A font that isn't installed falls back to its default with a note in the status bar. Files open
in Scry's own editor (Article 9); there is no external editor, and an `editor` key left in an old
config is ignored.

---

## Article 4 — Look and feel

Everything is drawn after the VS Code element named in each section.

### 4.1 UI mockup

```
+--------------------------------------------------------------------------------------------+
| ● ● ● [◧] (s) │ ▸ claude × │ ▸ zsh │ +                                          [◫▤] [◨]     |  title bar + tabs
|  ╭───────────────╮ ╭────────────────────┬────────────────────╮ ╭──────────────────────────╮ |
|  │ Explorer│Source│ │ ▸ claude        ⋯ │ ▸ nav            ⋯ │ │ Agents (ACP)             │ |  pane headers
|  │ ~/code/scry  ⋯ │ │ $ claude           │ $ ls               │ │                          │ |
|  │ ▾ crates      │ │ > fix the bug      ├────────────────────┤ │                          │ |
|  │   ▸ scry-app  │ │                    │ app.rs  src      ⋯ │ │                          │ |
|  │   ▸ scry-core │ │                    │ 12 let a = 1       │ │                          │ |
|  │   Cargo.toml  │ │                    │ 13 let b = 3       │ │                          │ |
|  ╰───────────────╯ ╰─────────────────────────────────────────╯ ╰──────────────────────────╯ |
|  NORMAL  ⎇ main ↑2 ↓0  M 3 A 1 D 0              app.rs  Ln 13   Side by Side                |  status bar
+--------------------------------------------------------------------------------------------+
```

`[◧]` toggles the left pane, `(s)` is the project switcher (4.5), then the active project's tabs.
The middle card shows the active tab's panes (9.8), here a terminal beside a terminal over a file;
the right card is the ACP agent panel (Article 14), hidden until opened (set aside for now: it
isn't shown).

### 4.2 Theme, fonts, icons

- Built-in themes **Scry Dark** and **Scry Light**: VS Code's "2026 Dark" and "2026 Light"
  (`theme-defaults/themes/2026-*.json`); the middle card uses the editor colour, darker than the
  side cards. Dark tab bars are VS Code's `#202122` (sampled), so an active tab in the editor
  colour `#121314` stands out
- **Themes are data.** A theme is a TOML file of named colours (tokens); nothing Scry draws takes
  a colour from anywhere else (brand logos in process icons keep their own). The format lives in
  `scry-core` with no UI code, so other clients (the planned phone apps) can read the same files.
  A theme file has `name`, `appearance` (`"dark"` or `"light"`), an optional `extends`, and
  tables of `"#rrggbb"` / `"#rrggbbaa"` colours:
  - `[ui]`: surfaces, text, borders, tabs, lists, inputs, buttons, badges, status bar, links,
    match highlights, completion kinds, inline code, the agent panel's accent and running card
  - `[syntax]`: one per token kind (keyword, string, comment, function, type, number, constant,
    …), for the editor, diff view and markdown
  - `[terminal]`: the 16 ANSI colours (`black` … `bright_white`), background, foreground, cursor,
    selection
  - `[diff]` (lines, words, gutter, the `+n` / `−n` badges), `[git]` (decorations), `[vim]` (mode colours, cursor, selection)
  - A key a theme leaves out comes from `extends` (another theme by name), else from the built-in
    theme of its appearance, so a theme can be a few lines. Unknown keys and colours that don't
    parse are reported in the status bar and skipped; the rest of the theme applies
- **Where themes come from:** the built-ins, then `~/.config/scry/themes/` (`*.toml`, and VS
  Code colour themes as `*.json`, below); a later one of the same name wins. Extensions will add
  their own folders to this list. Saving a theme file applies it at once, like `config.toml`
- **Choosing:** `theme` in `config.toml` (3.5): one theme always, or a dark and a light one that
  follow the OS appearance (the default, Scry Dark / Scry Light). **Color Theme…** (Scry ▸
  Settings, ⌘K ⌘T as in VS Code) lists every theme; moving through the list shows each live,
  Esc goes back, Enter keeps it and writes it to `config.toml` (keeping its comments). While
  themes follow the OS, a theme of the OS's appearance becomes that appearance's (`theme.dark`
  or `theme.light`); any other pick, or a fixed `theme`, becomes `theme = "Name"`, so the theme
  picked is the one shown
- **VS Code themes:** a VS Code colour theme (`.json`, as in an extension's `themes/` folder)
  works as it is: its `colors` map onto Scry's tokens (`editor.background`, `sideBar.background`,
  `tab.*`, `list.*`, `diffEditor.*`, `gitDecoration.*`, `terminal.ansi*`, `focusBorder`,
  `button.*`, `statusBar.*` and the rest of one table), its `tokenColors` scopes onto the syntax
  kinds (the most specific selector wins; selectors by context, `meta.tag string`, are left
  out), and its `type` picks the built-in that fills what it doesn't say. A theme without a
  `name` takes its file's. VS Code's `include` isn't followed (reported); a TOML theme can
  `extends` a VS Code one
- Spacing, corner radii and text sizes aren't theme keys yet (the theme's tables leave room for
  `[ui.radius]` and the like)
- UI font: the system font (SF Pro on macOS); code font: monospace (SF Mono / Menlo by default,
  configurable, 3.5). Glyphs the code font lacks (the Nerd Font icons in shell prompts and nvim
  status lines) fall back to Symbols Nerd Font, bundled with Scry (Nerd Fonts 3.5.1, MIT; its
  icon sets keep their own licences, listed in its README), or to `symbol_font` (3.5). (The
  bundled copy maps `m` to one of its icons: GPUI won't load a font without an `m`, and would
  quietly put another font in its place.) The
  terminal sends icon characters (the Private Use Areas, U+E000–F8FF, U+F0000–10FFFD) straight to
  that font, rather than leaving the choice to macOS' fallback, and sizes and places each icon by
  Ghostty's Nerd Font rules (12.4), as Rex does; in the terminal, diff view, completion,
  hover and the vim command line
- Icons: VS Code's Codicons (CC-BY 4.0), bundled as SVGs (GPUI won't load the Codicons font
  because it has no `m` glyph)

### 4.3 Window and panes

Like Zed: a thin title bar on top, then the three panes (files | editor | agent) flush with each
other and the window's edges, square-cornered and separated only by 1 px lines in the card border
colour (`#2a2b2c` dark, `#e5e5e6` light), then a line and the status bar. The panes are still
called cards elsewhere in this spec. The lines between panes are the resize handles (5.4).

Under the editor area (only the editor: the side and agent panes stay full height) the **bottom
panel** opens, like VS Code's panel, separated by a 1 px line: it holds Problems (11.9). Hidden
until opened.

### 4.4 Title bar

Scry's own title bar, like VS Code's custom title bar on macOS but 40 px tall: a transparent
titlebar with the traffic lights inside it, then the project switcher (4.5), the active project's
tabs (9.8), and on the right: the `DEV` badge in debug builds (3.3), toggle agent panel (ACP,
Article 14; left out while the panel is set aside) and toggle side pane (Codicon
`layout-sidebar-right`, ⌘B). The pane toggles are round buttons, like the switcher, 32 px (the
tabs' track height). (Side by side / Inline is switched from the status bar, 4.8.)
While the side pane (Explorer / Source Control, 6.1) is shown at the right, the part of the title
bar above it (as wide as the pane, starting with its 1 px line) holds the pane's tabs (6.1) and
ends with the side pane toggle; the project's tabs (centred) end before it, above the middle card,
so showing the side pane pushes them left and hiding it brings them back.
Likewise, while the agent panel is shown, the part above it (as wide as the panel, starting with
its 1 px line) holds the panel's thread tabs (14.2) and ends with the agent panel toggle.
Drag empty space to move the window, double-click to zoom (Scry moves the window itself, so tabs
and buttons in the title bar drag and click as themselves). The title bar uses the editor tab
bar's tone (`#202122` dark, `#f0f0f3` light) so the active tab stands out.

### 4.5 Project switcher and tabs

The popovers (the project list, Quick Open 9.4, the server picker) have 16 px corners and their
rows and filter input 10 px ones, concentric inside the 6 px padding. Badges (change counts, the
`DEV` badge, the vim mode) are pills.

The project switcher is a pill button: its icon (Codicon `layers`) and the active project's
server's name ("This Mac", or the host as in the server picker; cut short with `…` past 140 px),
with a `●` when another project's repository changed in the background. Clicking it shows a list under it, like
the server picker (client-server.md 6.6), grouped by server: a header per server ("This Mac"
first, then each remote host in the order its projects were opened, with its connection dot as in
the server picker), and under it that server's open projects: icon (a small coloured square with
the repo's first letter), name, dimmed branch and change count badge, the active one highlighted,
a `●` for background changes, `×` on hover to close it. Only open projects are listed: a closed
one leaves the list (its folder stays among the server's recent folders in the server picker,
client-server.md 6.6), and a server with no open project has no header. Then "New Session" (⌘O, opens a folder as a new project) and "Add Remote Host" (⇧⌘O, the server
picker). Click a row or use ↑ ↓ Enter to switch; Esc or a click outside closes the list.

The tabs after it are the active project's (9.8): pills in a rounded track (4.6), centred in the
title bar. The active pill is raised (the pill colour and a soft shadow); the others are text
on the track, dimmed, with a soft fill on hover. Any pill shows its close `×` on hover.
- A tab shows its panes' icons (up to 4): its focused pane's first, on top, then the others in
  reading order, 18 px tiles stacked like avatars (each tucked 7 px under the one before, ringed
  in the pill's colour), terminals' as
  app-style tiles (12.2), then its focused pane's title (a terminal's process, a file's name) and dimmed
  folder (a terminal's working directory, `~` for home; a file's folder), a `●` while a file in it
  has unsaved changes (`×` on hover). The `●` /
  `×` sit over the pill's right end, on the pill's colour, covering the end of the title rather
  than taking room; the `×` shows on hover
- While a tab or pane is dragged over a pill, the pill is outlined in the focus colour
- `+` opens a new tab with a terminal (⌘T); drag a tab onto another to reorder them; drop a pane
  (9.8) on a tab to move it there

### 4.6 Tabs

The title bar's tab groups (the project's tabs, 4.5, and the left pane's, 6.1) are pills in a
track, like a segmented control:
- Track: 32 px tall, fully rounded, 2 px padding and gaps, a shade darker than the title bar
  (`#18191a` dark, `#e4e4e8` light)
- Pill: 28 px tall, fully rounded, 10 px side padding, 6 px gaps between its icon (16 px), title
  and the rest; the active pill in the pill colour (`#313233` dark, `#ffffff` light) with a soft
  shadow and the bright text colour, the others with no fill (half the pill colour on hover) and
  the dimmed text colour. A 1 px × 14 px separator (`#3a3b3c` dark, `#cecece` light) sits
  between two pills, hidden beside the active pill and beside the one under the pointer. The project's pills are up to 240 px wide and shrink evenly to fit
  (the folder first, then the title truncates) down to 64 px; past that they scroll sideways inside
  the box (a trackpad's sideways swipe or a mouse wheel; the `+` stays put), a tab running past an end cut by its rounded end (a half ring in
  the title bar's colour over each end covers what's outside the curve, since GPUI clips to
  rectangles), and switching tabs scrolls the active one into view. The tabs never
  run under the title bar's buttons

Cards have no tab bars: the left card starts with its title row (actions on the right), the right
card (Article 14) too, and the middle card's panes have slim headers (9.8). The left card's text
is 1 px smaller than the rest of the UI (12 px rows, 11 px folder paths, status letters and
titles, 10 px badges), like VS Code's denser side bar.

### 4.7 File icons

VS Code's built-in "Modern" file icon theme (MIT, monochrome SVGs, bundled from VS Code by
`scripts/gen-file-icons.py`, which also writes the lookup table), looked up like VS Code: by file
name, then extension longest first (`d.ts` before `ts`), then the extensions and file names of
the languages the theme maps (from VS Code's built-in language contributions), else the plain
file icon; folders use the theme's folder / open-folder icons. Icons take the label's color (git
status colors included, in the Explorer); the Source Control list keeps names and icons in the
text color. Used in the Explorer, the Source Control list, editor tabs and Quick Open.

### 4.8 Status bar

VS Code's status bar with a 1 px top line, on the window background (small Codicons, compact labels),
one per project. From left to right:
- Vim mode badge, colored per mode (10.7); in COMMAND and SEARCH mode the bar becomes the `:` /
  `/` input line, like vim's command line
- Branch with ahead/behind counts against upstream (↑ ahead, ↓ behind); a detached HEAD shows the
  short SHA
- Change counts by status (M / A / D / U / conflicts) in the status colors
- Language server state and ⊗ errors ⚠ warnings (11.8); clicking the counts opens Problems (11.9)
- The active file's path and position: `Ln 13` in a diff, `Ln, Col` in a file tab; "n of m"
  while searching
- Diff mode: Side by Side / Inline; clicking it switches
- Watcher state, only when something's wrong: Reconnecting… / Server stopped, or not watching
  (with the error, e.g. git not found); nothing while it's live
- Short messages (saved, copied, errors) appear here for a few seconds
- Clicking the branch or counts focuses the file list

### 4.9 Motion

Panes and tabs move to their new places rather than jumping, like real objects: short (180 ms for
panes, 160 ms for tabs), easing out (fast, then settling), never blocking input; a change made
while one is moving starts from where things are on screen. Off with `animations = false` (3.5)
or macOS' Reduce Motion (System Settings → Accessibility → Display), when every change is
instant.
- Splitting (9.8): the new pane grows in from the divider along the split's axis while its
  neighbour gives way; its content fades in
- Closing a pane: it shrinks away along the axis it shared with its neighbour, fading, as the
  neighbours grow into its space
- Moving a pane by drag and drop, docking a floating one, and full (zoom) and restore: every pane
  of the tab slides and resizes from its old place to its new one
- Floating a pane: its card fades in, growing from 96 %
- Switching tabs: the raised pill slides along the track from the old tab to the new one, and
  the new tab's panes slide in from the side of the tab left (24 px) as they fade in
- Opening and closing tabs: the other pills glide to their new places, and a new pill grows in
  from nothing
- A tab's icon stack (4.5): when another pane is focused, its icon glides to the front and the
  others slide back to their new places
- The side pane's Explorer / Source Control pills (6.1): the raised background slides between them
- Showing and hiding the side panes (⌘B, ⌥⌘B, 5.2): the pane's width grows from or shrinks to
  nothing, its content sliding in from (or out to) the window's edge while the middle card gives
  way; the title bar's part above the left pane (4.4) follows its width, its tabs fading with it.
  (A pane that collapses for a narrow window, 5.4, doesn't animate)
- The model changes at once (keys, saves and tests see the new layout); only the drawing
  catches up

---

## Article 5 — Layout and global keys

### 5.1 Project tab keys

`⌘T` (and ⌃⇧`) opens a new tab with a terminal, `⌘O` opens a project, `⌘W` closes the focused pane
and then the project once none are left, `⌘1…⌘9` select a tab (`⌘9` = last), `⌘⇧]` / `⌘⇧[` next /
previous tab, ⌃Tab / ⌃⇧Tab next / previous project.

### 5.2 Pane toggles

VS Code's: `⌘B` (`ctrl-b` on Linux / Windows) shows or hides the side pane (6.1), `⌥⌘B` (`ctrl-alt-b`) the
right (ACP agent) pane, hidden by default; the title bar buttons do the same. (⌥⌘B does nothing
while the panel is set aside, Article 14.)
- Hiding the pane that has keyboard focus moves focus to the editor area (the active tab), so keys
  keep going somewhere visible; showing a pane doesn't take focus
- Which panes are shown is kept per project in the session (3.4)
- `⌘J` (`ctrl-j`) shows or hides the bottom panel (4.3), as in VS Code; `⇧⌘M` (`ctrl-shift-m`)
  shows it and focuses Problems (11.9)
- On Linux / Windows, `ctrl-b` typed in a vim-mode editor stays vim's (page up), and the terminal
  keeps it (tmux and shells use it): toggle from another pane or the title bar there

### 5.3 Focus

- ⌘` focuses the last-focused terminal tab (opening a terminal in the active group if there is
  none) and, from a terminal, goes back to the file list; clicking elsewhere also leaves it
- ⌃⇧` opens a new tab with a terminal (12.1)
- In the terminal, Esc goes to the program (agents use it to interrupt); ⌘ shortcuts and ⌃⇧
  letter chords (e.g. ⌃⇧G) still reach Scry, like VS Code's terminal (a terminal can't tell ⌃⇧G
  from ⌃G anyway)
- Vim (file tabs and diffs) takes plain and ⌃ keys only: ⌘, ⌃⇧ and ⌃⌥ chords go to the app, so
  ⌃⇧G and ⇧⌘E work with an editor or a diff focused
- Tab switches between the file list and the diff; Esc in a diff (vim off) goes back to the list

### 5.4 Resizing and narrow windows

- All three panes resize by dragging the lines between them (a 5 px grab area, the focus colour
  on hover and while dragging, like the sashes between panes, 9.8); sizes are saved per project
- Panes in a tab resize by dragging the sashes between them (9.8)
- The bottom panel resizes by dragging the line above it; its height is saved per project
- Narrow windows: the agent panel collapses first, then the file list

---

## Article 6 — Source Control

The left card's Source Control tab: VS Code's Source Control view, for the git repository that
contains the Explorer's folder (12.6). When the folder isn't in one, the view says "The folder
isn't a git repository" and the status bar shows no branch or counts. When the Explorer moves into
another repository the view, the Graph and the watcher switch to it, and diff tabs of the old one
close (they follow the live status).

### 6.1 Side pane tabs

The side pane (Explorer / Source Control / Search) is at the window's right. Its tabs are a small
pill group (4.6) of icons alone (Codicons `files`, `source-control` and `search`), in the title bar
(4.4) above the pane while it's shown, fading with it as it grows or shrinks. The choice is kept
per project (Source Control by default); `⇧⌘E` shows the Explorer, `⌃⇧G` Source Control, `⇧⌘F`
Search (6.8), each focusing its list or field (and showing the pane when it's hidden).

### 6.2 Changes list

- "Source Control" title row with a list / tree toggle and a `⋯` menu; the commit box (6.4);
  collapsible groups (Staged Changes / Changes / Merge Changes) with count badges
- Rows: file icon (4.7) and file name in the text color, dimmed folder path, and the status
  letter on the right in the status color (deleted files struck through). Letters M, A, D, R, U,
  C in the 2026 themes' git decoration colors (dark): modified `#E5BA7D`, added / untracked /
  renamed `#73C991`, deleted and conflict `#F48771`
- List or tree view (saved per project); the tree compacts single-child folders (`app/src`),
  lists folders before files, and folders collapse with a click, `h` / `l`, Enter
- Filter field at the bottom (`Filter (e.g. text, *.rs)`; a full text input: cursor, selection,
  `⌥` / `⌘` word and line movement, copy / cut / paste, input-method composition); `/` focuses it.
  Plain text matches anywhere in the path (case-insensitive); a query with `*` or `?` is a glob
  matched against the file name, or against the whole path when it contains `/`; groups left
  empty are hidden
- Selecting a row opens its diff in a preview tab (9.1); Enter or a double-click keeps the tab

### 6.3 Live updates

The list, the open diff and the Explorer update within ~200 ms as files change on disk or in the
index (2.4). Rows of files that just changed flash briefly (an accent highlight fading over
~1.2 s).

### 6.4 Commit box

- At the top of the list: a message field (placeholder `Message (⌘Enter to commit on
  "<branch>")`) and a full-width blue Commit button; ⌘Enter in the field (or in the list) commits
- Empty message: nothing happens but a status-bar hint. Nothing staged but changes present: ask
  "Stage all your changes and commit them directly?" (stages everything, untracked included)
- Commits run git's hooks in the background; failures show git's output in a dialog; success
  clears the message and shows the new commit's short id
- The Commit button is a split button; its chevron opens: Commit, Commit (Amend), Commit & Push
  - Amend rewrites the last commit with what's staged; an empty message keeps the old one. If the
    last commit is already pushed, ask first (the next push would need `--force`). Nothing to
    amend before the first commit
  - Commit & Push pushes after a successful commit; a branch without an upstream is published to
    `origin` (or the only remote) with `--set-upstream`. Git never prompts (no terminal): a
    failed push shows git's message, the commit stays

### 6.5 Generate Commit Message

VS Code's ✨ (Codicon `sparkle`) at the right of the message field writes a one-line message (the
first line of the reply) for the staged changes (all changes, untracked files listed, when nothing
is staged) and puts it in the field.
- The command is `commit_message_command` (3.5), split like a shell command, never run through a
  shell; it gets the instructions and the diff (capped at 200 KB) on stdin and prints the message
- The diff is sent only when the button is clicked
- While it runs the icon spins (Codicon `loading`) and the button is disabled; failures (no
  command, non-zero exit, empty output) show in the status bar

### 6.6 Stage, unstage, discard

- Row actions on hover (and on the selected row), right of the name: open file, then
  - Changes: discard, stage (`+`)
  - Staged Changes: unstage (`−`)
  - Merge Changes: stage (marks the conflict resolved)
- The same actions on group headers (every file in the group) and, in the tree view, on folders
  (the files under them)
- Discard always asks first, naming the file (or the count). Tracked files are restored from the
  index; untracked files are moved to the Trash (never deleted outright)
- The list refreshes right after each action
- Keys: Space on a file stages it (unstages in Staged Changes; on a header or folder it
  collapses), `d` (vim) or ⌘⌫ discards the selected file, group or folder (same confirmation),
  ⌘Enter commits (the message field gets focus if it's empty)

### 6.7 Graph

VS Code's Source Control Graph: a collapsible section under the changes, sharing the pane's height
with them (its header stays when collapsed), titled "Graph" with a refresh button.
- History of HEAD and its upstream (`git log --topo-order`, newest 200 commits), one 22 px row per
  commit: the graph (lanes 12 px apart in VS Code's `scmGraph.foreground1–5` colors — `#FFB000
  #DC267F #994F00 #40B0A6 #B66DFF` — straight lines, curves into and out of merges, a dot per
  commit, a ring for HEAD), the subject, and ref badges for the current branch (filled, branch
  icon), remote branches (cloud icon) and tags (tag icon)
- Reloaded with every repository refresh
- Clicking a commit expands it to the files it changed (against its first parent; icon, name,
  dimmed folder, status letter); clicking a file opens a read-only diff tab of it at that commit,
  titled `name (abc1234)`

### 6.8 Search

VS Code's Search view, the side pane's third tab: text across the project's files.
- `⇧⌘F` (`ctrl-shift-f`) shows it and focuses the query, filled with the active editor's
  selection (one line) when there is one
- Fields: the query with three toggles, **Aa** match case (off: smart-case, as vim's search,
  10.2), **ab** whole word and **.\*** regular expression; a chevron opens the replace field
  (`$1` … in a replacement with regex on); "files to include" and "files to exclude", in the
  Source Control filter's syntax (6.2: text in the path, or globs), several separated by commas
- Searches as you type (a moment after the last key). The files are Quick Open's (9.4): git's
  files without ignored ones, else the folder's, up to 20,000; binary files (a NUL in the first
  8 KB) and large ones (over the read limit, client-server.md 6A.4) are skipped. An open file is
  searched in its unsaved text. For a remote project the server searches (client-server.md 4.4)
- Results: "N results in M files" (with "stopped at 20,000" when there are more, or the regular
  expression's error), then grouped by file like Problems (11.9): a header (file icon, name, the
  folder dimmed, a count; it folds), then a row per match with its line, the match highlighted;
  with replace text the match is struck through and the replacement follows it
- A click shows the match in the editor (selected) and keeps focus in the list; a double click or
  Enter goes there. Arrows, Home / End, ←/→ fold; Esc goes to the editor; with vim on,
  `j k gg G h l o` (10.2). Hovering a row shows **Replace** (that match, or the file's) and
  **Dismiss** (drops it from the results)
- **Replace All** asks first ("Replace 42 matches in 9 files?"). Files that aren't open are
  written to disk; open files get the change unsaved, one undo step each. The status bar says
  "Replaced 42 matches in 9 files" and the search runs again
- The query, options and globs are kept per project in the session

---

## Article 7 — Explorer

The left card's Explorer tab: VS Code's file explorer.

### 7.1 Tree

- The root is the focused terminal's working directory (12.6); before any terminal reports one,
  the project's folder. The title row says `Explorer`
- Inside a git repository: every file under the root, tracked and untracked (`git ls-files`);
  gitignored ones dimmed, and ignored folders like `target/` or `node_modules/` arrive as one
  entry, read from disk only when opened
- Outside one: every folder is read from disk when opened (`read_dir`), with no git decorations;
  dot-files are shown
- A root row with the folder's name (collapsible) and indent guides; folders first, then
  files, by name; folders holding a single folder compact into one row (`src/ui`)
- Git decorations: the name and icon in the status color plus the status letter; folders
  containing changes show a dot in that color

### 7.2 Behaviour

- A single click opens the file in a preview tab; a double-click (or editing it) keeps the tab
- The tree reveals and selects the active editor tab's file
- Live: files appearing, disappearing or changing status update the tree (6.3)
- Keys: as the file list (arrows / `j k`, `h l` to fold, Enter / `o` to open)
- Right-click a row for its context menu (it selects the row without opening a preview; empty
  space acts on the repository root)
- New File / New Folder / Rename open an inline name row in the tree: Enter confirms, Esc or a
  click elsewhere cancels; existing paths and names with `/` or `..` are refused, with the reason
  in the status bar
- Delete asks first and moves the file or folder to the Trash
- Cut / Copy keep a file clipboard (the cut row stays dimmed); Paste copies a file or folder into
  the selected folder, or moves it for a cut (naming copies `name copy`, `name copy 2`, …);
  pasting a folder into itself is refused
- Open to Side opens the file in a new pane to the right of the focused one (9.8)
- Renaming or moving a file updates its open tabs (and their language server documents), the
  Explorer, Quick Open's recent files and any tab under the moved folder
- A folder created in this session appears at once, even while it's empty (git never lists empty
  folders; after a restart it appears once it has a file)
- A context menu for file operations (shortcuts are read from the key bindings, so the menu
  always matches them)
  1. New File (keybind A)
  2. New Folder (keybind ⇪+A)
  3. Open to side (keybind V)
  4. Reveal in Finder (keybind ⌥⌘R mac alt+ctrl+v on other)
  5. Cut (keybind X)
  6. Copy (keybind Y)
  7. Paste (keybind ⌘V)
  8. Copy Path (keybind ⌥⌘C)
  9. Copy Relative Path (keybind ⌥⇪⌘R)
  10. Rename (keybind R)
  11. Delete (keybind ⌘⌫)
- Drag a file or folder onto a folder (or onto a file inside it, or the root row) to move it
  there: the target folder and its rows are highlighted while dragging, dropping on its own folder
  or into itself does nothing, and hovering a closed folder for a moment opens it. The drop asks
  first ("Move 'main.rs' into 'docs'?" — Move / Cancel); moves follow the Cut / Paste rules
  (existing names are refused, open tabs follow)
- Files and folders dragged in from Finder (or the system's file manager) are copied into the
  folder they're dropped on, with the same highlight; a taken name gets a free `name copy` name
  (as Paste does) and copying a folder into itself is refused

---

## Article 8 — Diff view

VS Code's diff editor, shown in diff tabs (9.1).

### 8.1 Diff content

What is compared, per group:
- Staged: HEAD (the original path for renames) → index
- Changes: index → working tree (untracked: nothing → working tree)
- Merge Changes: HEAD → working tree (the file with conflict markers)
- A commit from the Graph (6.7): its first parent → the commit

A side with a NUL byte in its first 8000 bytes shows "Binary file"; a side over 2 MB shows "File
too large to diff" with its size.

### 8.2 Look

- Side by side: two panes with line numbers, synced scrolling, filler rows for alignment, and
  curved ribbons in the gap joining each change block's lines on the left to its lines on the
  right (green added, red removed, amber changed)
- Inline: removed lines above added lines
- VS Code's diff colors: line backgrounds plus stronger word-level highlights; an overview ruler
  with change markers; "⋯ N unchanged lines" for long unchanged stretches
- Long lines scroll sideways (trackpad swipe or Shift+wheel), both sides together; the vim cursor
  stays in view
- Syntax colors on both sides (2.6)

### 8.3 Navigation

- Breadcrumb above the diff (`project › folder › file`) with "n of m" and ‹ › buttons for the
  previous / next change; F7 / ⇧F7 from anywhere, `]c` / `[c` in vim (10.2)
- Side by Side / Inline: the title bar switch, the status bar, ⌃⌘1 / ⌃⌘2, `:split` / `:inline`
- ⌘E, Enter / `o`, or double-clicking a line opens the file in a file tab at that line (9.1)

---

## Article 9 — Editor area

The middle card: the active tab's panes (9.8), each showing one item. Origin: an editor using GPUI
Kit's editor (https://gpui-kit.com/component/editor/), with tree-sitter highlighting, language
servers and full vim mode.

### 9.1 Panes

A pane shows one of:
- **Terminal** (Article 12), from ⌘T / ⌃⇧`, a split (9.8), or the project opening
- **File** (9.2), from the Explorer, Quick Open, a Source Control row's "open file", a diff (see
  below), or a definition in another file
- **Diff** (Article 8), from Source Control
- **Commit diff**, read-only, from the Graph (6.7)

Behaviour:
- A single click opens a preview (title in italics) that the next single click replaces; a
  double-click, Enter or an edit keeps it
- ⌘E (Open File, also in the app menu), Enter / `o` in a diff, or double-clicking a diff line
  opens the selected change's file, kept, at the diff's current line, focused; a deleted file
  can't be opened (the status bar says so)
- Where a file or diff opens: a file that's already open in a pane is focused there (switching
  tabs if needed). Otherwise it replaces what the focused pane shows when that's a file or diff
  without unsaved changes (or the pane is empty); else the tab's last focused such pane; else the
  focused pane splits to the right. A terminal, or a file with unsaved changes, is never replaced
- ⌘S saves, ⌘W closes the focused pane (the project once none are left)
- Files are keyed by absolute path, so a file from any folder can be open
- The Explorer reveals the focused pane's file
- Kept files are restored with the session (3.4); diffs follow the live status instead
- The pane header shows actions for the file type (Markdown: 9.6)

### 9.2 File tabs

- GPUI Kit's editor, editable, with line numbers, folding, find / replace (⌘F, 9.10), multiple
  cursors, soft wrap (3.5), the code font and size from config
- A dot replaces the close button while there are unsaved changes; ⌘S saves (written
  atomically); closing an unsaved tab asks Save / Don't Save / Cancel
- A file changed on disk reloads by itself when the tab has no unsaved changes, otherwise asks; a
  deleted file marks the tab (strikethrough)
- Vim mode drives the editor when on (Article 10); language servers add diagnostics, completion,
  hover and navigation (Article 11)
- Right-click opens VS Code's editor context menu at the pointer, each item with its shortcut on
  the right, read from the key bindings (so it always matches). On macOS it's a native menu
  (AppKit `NSMenu`, so it has the system's glass material), its shortcuts set as the items' key
  equivalents (a shortcut that's a chord, like ⌘K V, isn't shown); on Linux / Windows Scry draws it
  (GPUI Kit's menu). Items: Go to Definition (F12), Rename Symbol (F2), Show Code Actions (⌘.); Cut (⌘X), Copy
  (⌘C), Paste (⌘V); Copy File Name and Line (⌥⌘C, 9.3); Select All (⌘A). Items that can't apply
  are disabled (no language server; Cut and Paste outside Insert mode in vim, where the editor is
  read-only). ↑ ↓ Enter and typing an item's name work in it; Esc or a click outside closes it and
  the editor keeps focus

### 9.3 Copy location

⌥⌘C in a file tab copies the file name with the cursor's line (`example.rs:10`), or the selected
lines' range (`example.rs:10-14`; vim's Visual selections too; a selection ending at the start of a
line leaves that line out), for pasting into an agent or a chat. The status bar says what was
copied.

### 9.4 Quick Open

VS Code's Go to File. ⌘P, from anywhere in the project, shows a box at the top of the window,
centered and as wide as VS Code's (62% of the window, at most 600 px), with a search field ("Search files by name (append : to go to line or @ to go to
symbol), or paste a path") over a list (file icon, name, dimmed folder).
- **Empty field**: the project's recently opened files, most recent first (the active file
  first), kept with the session (up to 50). Hovering a recent row shows `×` to remove it
- **Typing** filters fuzzily (letters in order, case-insensitive): matches in the file name beat
  matches in its path (a query with `/` matches the whole path), word starts (after `/ . _ -`,
  camelCase) and runs of letters rank higher, then shorter paths; spaces are ignored. Results come
  in two groups, **recently opened** then **file results** (every file in the Explorer's
  repository from `git ls-files`, gitignored ones left out; outside a repository, the files under
  the Explorer's folder, skipping dot-folders, up to 20,000; re-listed in the background each time
  the box opens),
  labelled on their first row. Matched letters are bold in the highlight color
- **`:line`**: `name:12` / `name:12:5` open the file at that line (and column); a lone `:12` goes
  to line 12 in the active file ("Go to line 12")
- **`@symbol`**: the active file's symbols from its language server (11.6), nested ones indented,
  with kind icon and dimmed detail, filtered by what follows the `@`. The selected symbol is
  previewed: the editor puts the cursor on it with its line in the middle while the box keeps
  focus; Enter keeps it there, and Esc, a click outside or leaving `@` puts the cursor, selection
  and scroll back. Without a server it says so
- **A pasted path** (absolute, `~/…`, `file://…`, or repo-relative, optionally with `:line`) that
  exists opens directly, also outside the repository
- **Keys**: ↑ ↓ (⌃P ⌃N, ⌘P again) move the selection; Enter (or a click) opens it in a kept tab
  and focuses it; Esc or a click outside closes the box and focus goes back where it was

### 9.5 Syntax highlighting

tree-sitter through GPUI Kit for the languages of 2.6, using the theme's token colors (Scry
passes its colors to the editor as a highlight theme). The language comes from the same path rules
as the diff view; other files open as plain text.
- Markdown (`.md`, `.markdown`, `.mdx`), like VS Code: headings and their `#` marks bold in the
  constant blue, list markers in the type orange, code spans and fences' contents colored (fences
  in their own language), links in the string blue, `*emphasis*` italic, `**strong**` bold
- Markdown tabs use Scry's adapter around the kit's highlighter: the kit caps each injection layer
  at ~20 ms, and Markdown's inline grammar is one layer over the whole file, so long files lost
  all inline styling; the adapter tries the same 2 ms parse, then reparses fully off the UI thread
  (150 ms after typing pauses) and swaps the result in
- Markdown folds by heading section (to its last non-blank line) and fenced code block (the
  closing fence stays visible)

### 9.6 Markdown preview

VS Code's. The editor draws every line at one size (as VS Code's and GPUI Kit's do), so headings
get their sizes in a rendered preview, GPUI Kit's Markdown view.
- Rendering: headings at VS Code's preview sizes (h1 2×, h2 1.5×, h3 1.25×, h4 1×, h5 0.875×,
  h6 0.85× of 14 px), lists, tables, quotes, inline code and fenced code (syntax colors from the
  theme), links; 26 px side padding, scrolling on its own; it follows the buffer as you type
  (unsaved text too)
- Modes: ⌘K V shows the preview to the side (editor | preview, half and half); ⌘⇧V shows it alone
  in place of the editor; the same keys again go back. Handled before vim, so `v` after ⌘K doesn't
  start Visual mode. The side preview lives inside the file's pane
- Pane header actions: "Open Preview" (Codicon `preview`, ⌘⇧V) and "Open Preview to the Side"
  (Codicon `open-preview`, ⌘K V), each highlighted while showing; while the preview is in place,
  the first shows `go-to-file` and goes back to the editor
- The side split is resizable like VS Code's sash: drag the divider (a 1 px line with a 5 px grab
  area, the focus color on hover and while dragging; each side keeps at least 15%), double-click
  it for half and half
- Scroll sync both ways (VS Code's `markdown.preview.scrollPreviewWithEditor` /
  `scrollEditorWithPreview`): the preview is a list of the document's top-level blocks (headings,
  paragraphs, lists, code blocks, quotes, tables…, split with tree-sitter-md), each rendered by
  the kit's Markdown view and knowing its source lines. As the editor scrolls, the block holding
  the editor's top line goes to the top of the preview, offset by how far into the block that
  line is; scrolling the preview moves the editor back the same way. Each frame compares both
  sides with the last frame and the one that moved leads, so wheel, trackpad, the preview's
  scrollbar and keyboard scrolling all count; the follower's own movement, and the preview
  re-laying out after an edit, aren't echoed back. Editor positions are file lines converted
  through the editor's display map, so folded sections and wrapped lines line up. Link reference
  definitions are given to every block so reference links still resolve

### 9.7 Git gutter

VS Code's quick diff: file tabs compare the buffer, as typed, with the file's version in the index
(`git show :<path>`) and mark changes in a thin strip beside the line numbers: added lines green
(`#2ea043`), modified lines blue (`#0078d4` dark / `#005fb8` light), and a red (`#f85149`) marker
between lines where lines were deleted; the same colors mark the scrollbar's left lane.
- A hunk with both old and new lines counts as modified
- Untracked files and files outside the repository show no marks
- The marks update as you type (debounced ~100 ms); the index version is re-read after each
  repository refresh (staging, commits, checkouts) and on save

### 9.8 Tabs and panes

Like tmux windows or iTerm tabs. A project has tabs, shown in the title bar (4.5); each tab is a
tree of splits whose leaves are panes, nesting both ways; each pane shows one terminal, file or
diff (9.1) under a slim 24 px header.
- Pane header: the item's icon and title (a terminal's process, 12.2; a file's name with its
  folder dimmed; a diff's file and side, in its status colour), italic for a preview, then on the
  right its actions (a diff's "n of m" and previous / next change; Markdown's preview buttons,
  9.6), then split right, split down, floating (Codicon `multiple-windows`, highlighted while
  floating), full (`screen-full`; `screen-normal` while zoomed; not on a floating pane) and close
  (a dot while a file has unsaved changes), all square buttons with 4 px rounded corners, 20 px in the 24 px header so they
  clear its edges, with 16 px icons (Codicons' grid, sharp on 1x screens), their hover answering at once (only the project redraws, its cached panes
  reused). A terminal's title is followed by its working directory, dimmed
  (`~` for home); a terminal shows the plain `terminal` glyph (its tab keeps the process tile).
  The header is part of the pane: the pane's background, no line under it; the focused pane's
  title is bright, the others dimmed. Its buttons are faint (45 %) until the header is hovered
  (always full while a file has unsaved changes or the pane floats)
- Floating: the button takes the pane out of the tab's splits and floats it above the other panes
  as a card (8 px corners, a border and shadow), first 60 % of the tab's area each way, centred,
  each further one nudged 4 %. Drag its header to move it, and any edge (6 px) or corner (14 px)
  to resize it, like a window, with the matching resize cursor (it stays inside the area, at
  least 20 % each way). The card takes the mouse, so the panes beneath don't (no selecting text
  under it while dragging); its place is kept as fractions of the
  area, so it follows the window's size, and with the session. The button again docks it right of
  the last focused split pane. The tab's only split pane can't float (the status bar says so)
- Full: the button or ⌘⇧↵ zooms the pane to fill the tab's area, like tmux or iTerm2, hiding the
  other split panes (floating ones stay); the button again, ⌘⇧↵, focusing another pane, switching
  tabs, splitting or closing it brings the layout back. Not saved with the session
- New tab: ⌘T, ⌃⇧` or the `+` after the tabs, with a terminal in the focused terminal's folder
  (12.6). Tabs: ⌘1…⌘9, ⌘⇧] / ⌘⇧[, a click; vim's `gt` / `gT` in a file also cycle them
- Split: `⌘\` to the right, `⌘K ⌘\` down, or the header's buttons: a new pane beside the focused
  one showing the same file or diff (a second editor, like VS Code; open another file to fill
  it), or a new terminal in the same folder when the focused pane is a terminal
- Focus: clicking a pane, `⌘K ⌘←/→/↑/↓` (to the neighbour sharing the most edge, the first on a
  tie). A terminal taking focus also focuses its pane
- Vim's window keys (`⌃w v` / `⌃w s`, `⌃w h/j/k/l` between panes) are **Planned**
- Sashes between panes are like the Markdown preview's (9.6): a 1 px line with a 5 px grab area,
  the focus colour on hover and while dragging, each side at least 15%; double-click evens them
- Closing a pane gives its space to its neighbour; closing a tab's last pane closes the tab (the
  next one shows); the project's last pane, when closed, leaves an empty pane showing "New
  Terminal ⌘T" and "Go to File ⌘P", and ⌘W there closes the project
- Closing a tab with ×: files with unsaved changes ask Save / Don't Save / Cancel first, and its
  terminals end
- Drag a pane by its header onto another pane: near an edge (the outer quarter) it moves to that
  side of it, in the middle the two swap; the drop area is tinted with the focus colour while
  dragging. Dropped on a tab (4.5), it moves into that tab, right of its focused pane. A pane
  that leaves a tab empty closes it


### 9.9 Find and replace in a file

VS Code's find widget, over the file tab's top right. Scry's own, not GPUI Kit's.
- ⌘F opens it with the selection (one line) or the word under the cursor; ⌥⌘F opens it with the
  replace row too
- The query has the Search view's toggles (6.8): **Aa**, **ab**, **.\***; the count shows
  "3 of 12" (or "No results", or the regular expression's error), and the status bar shows it too
- Every match is highlighted, the current one more strongly, and marked on the overview ruler.
  Matches update as the file changes
- Enter / ⇧Enter (and F3 / ⇧F3, ⌘G / ⇧⌘G) go to the next / previous match, wrapping; ⌥Enter
  selects every match (multiple cursors). Esc closes it, the selection staying on the match
- In the replace field Enter replaces the current match and goes to the next one, ⌘Enter
  replaces all (one undo step); the buttons beside it do the same
- With vim on it works the same, replacing outside Insert mode too; vim's own `/` search (10.2)
  is separate
---

## Article 10 — Vim mode

Scry's own vim engine (no GPL code, 1.3), shipped as the built-in `vim` extension (Article 13):
its keys reach file tabs and diff views through the extension API (13.3), and the file list's and
Explorer's vim keys are its key bindings (13.4). Turning it off (`[extensions] vim = false`, or
`vim_mode = false`) leaves plain keys everywhere.

### 10.1 Scope

- On by default; turned off (13.7) it gives plain arrow / mouse navigation everywhere
- Works in the file list, the Explorer, diff views (read-only) and file tabs (editing)
- Off in the terminal, which gets all keys

### 10.2 File list and diff view

- Motions: `hjkl`, `w b e`, `0 ^ $`, `gg G`, `{ }`, `⌃d ⌃u ⌃f ⌃b`, counts (`5j`)
- Search: `/ ?`, `n N`, `* #` (smart-case, literal, not regex)
- Visual: `v V ⌃v` (characters, lines, block), `y` copies to the system clipboard; `yy` copies
  lines
- Diff: `]c [c` next / previous change (with counts), `zo` / `za` open the fold under the cursor,
  `zc` / `zM` fold everything again, `zR` open all folds, Enter / `o` open the file at the cursor
  line, `⌃w h` / `⌃w l` move the cursor to the other side (side by side)
- The cursor is a block on the active side, with the current line's number highlighted; it dims
  when the diff doesn't have focus
- File list and Explorer: `j k gg G`, `h l` fold, Enter / `o` open; in the file list `/` focuses
  the filter and Tab switches focus between list and diff
- Problems (11.9): the same list keys
- Commands: `:inline`, `:split`, `:q`, `:tabnext` / `:tabprev`, `:{line}`

### 10.3 File tabs

- Modes: Normal (block cursor: the character under it is selected), Insert, Visual, Visual Line,
  Visual Block (10.4); Esc (also `⌃[`, `⌃c`) returns to Normal and steps back onto the last typed
  character
- Everything 10.2 has (motions, counts, search) plus `f t F T ; , %` and editing: `i a I A o O s
  S`, `x X`, `d c y > <` with motions, counts and text objects (`iw aw`, quotes `i" a" i' a'`,
  brackets `i( a( ib i[ i{ iB i<`), `dd cc yy >> <<`, `D C Y`, `p P` (charwise or linewise), `r`,
  `J`, `~`, Visual `d x c y r > < J ~ u U p`
- `u` / `⌃r` use the editor's own undo history; every vim command is one undo step
- `.` repeats the last change, including what was typed in Insert mode
- Registers: unnamed, `"a`–`"z` (`"A` appends), `"+` / `"*` the system clipboard. Yanks also go
  to the system clipboard (like copying in VS Code); deletes don't
- `>` / `<` indent by 4 spaces; `cw` changes to the word's end; `dw` stops at the line's end
- Language server keys (Neovim's defaults): `gd`, `K`, `grn`, `gra` (11.6, 11.7)
- Keys reach vim before the editor's own bindings (a keystroke interceptor), so Esc and Enter work
  in every mode; ⌘, ⌃⇧ and ⌃⌥ chords always go to the app (5.3). Outside Insert mode the editor is read-only,
  so nothing types by accident
- That includes the editor's own editing shortcuts that bypass vim: outside Insert mode ⌘X, ⌘V,
  ⌘⌫, ⌘⌦, ⌥⌫, ⌥⌦, ⌘[ / ⌘] and Tab do nothing (Cut and Paste are greyed out in the context menu
  too); ⌘Z / ⌘⇧Z still undo and redo, and the find bar's field is unaffected

### 10.4 Visual Block

`⌃v`: a rectangle by character columns (`$` stretches it to each line's end), drawn as one
selection per line.
- `o` / `O` swap corners; `d x c y r ~ u U p > < J :` work on the block
- `I` / `A` insert before / after the block on every line: the text is typed on the first line and
  copied to the others on Esc; `A` pads short lines, `I` and `c` skip them
- A blockwise yank pastes as a block (padding short lines, adding lines past the end)

### 10.5 Mouse

Dragging, double-clicking a word or shift-clicking selects and enters Visual (triple-click:
Visual Line); a plain click returns to Normal at that spot. In Insert mode the mouse selects as
usual (typing replaces the selection).

### 10.6 Ex commands

`:w`, `:q` (closes the tab, asking about unsaved changes), `:wq` / `:x`, `:e <file>` (opens it in a
tab), `:e` (reloads), `:N` (line), `:tabnext` / `:tabprev` (editor tabs), `:rename [name]`
(11.7), `:[range]s/a/b/[g]` with ranges `%`, `a,b` and `'<,'>` (literal text, not regular
expressions).

### 10.7 Mode indicator

The status bar's first item (4.8): NORMAL, INSERT, VISUAL, VISUAL LINE, VISUAL BLOCK, SEARCH,
COMMAND, colored per mode, with the pending command; hidden when `vim_mode = false`.

---

## Article 11 — Language servers

Started per language and root folder (11.2) when a file of that language opens; used by file tabs.

### 11.1 Finding servers

Servers per language: Rust `rust-analyzer`; TypeScript / JavaScript (and TSX / JSX)
`typescript-language-server --stdio`; Python `pyright-langserver --stdio`, else `pylsp`; Go
`gopls`; C `clangd`. Found in this order:
1. `config.toml`: `[lsp.rust] command = "rust-analyzer"`, `args = [...]`, `enabled = false` (any
   language Scry highlights can be given a server this way)
2. PATH (plus `~/.cargo/bin`, `~/go/bin`, Homebrew…, since apps opened from Finder get a short
   PATH), but only a binary that actually runs its version command (`--version`, `gopls
   version`), so a rustup proxy without the component is skipped
3. The native servers bundled inside installed VS Code / VS Code Insiders / Cursor extensions,
   newest version first (e.g. rust-analyzer from `rust-lang.rust-analyzer-*/server/`). Whole VS
   Code extensions can't run in Scry yet (they need Node.js and VS Code's API; see Article 13);
   their bundled servers can

Nothing is ever downloaded. A server that isn't found, or crashes twice (it's restarted once), is
reported in the status bar.

### 11.2 Protocol

- One server per command and root folder, started lazily. The root is the file's own project,
  not necessarily the tab's folder (a tab opened at `~` still gets rust-analyzer at the repo):
  walking up from the file's folder, no higher than the tab's folder, the root is
  - Rust: the outermost folder with a `Cargo.toml` (the workspace), not past a folder holding `.git`
  - Go: the nearest `go.work`, else the nearest `go.mod`
  - TypeScript / JavaScript: the nearest `tsconfig.json`, `jsconfig.json` or `package.json`
  - Python: the nearest `pyproject.toml`, `setup.py`, `setup.cfg` or `pyrightconfig.json`
  - C: the nearest `compile_commands.json`, `.clangd` or `compile_flags.txt`
  - otherwise (or with no marker): the nearest folder holding `.git`, else the tab's folder

  Files in one Cargo workspace share one rust-analyzer; files in two projects under one tab get
  one each. Changed-file notices go to the servers whose root holds the file
- Full-text document sync (debounced ~150 ms while typing, and sent right away before any
  request, so completion after `.` sees the `.`), `didSave`, `didClose`
- Positions negotiated as UTF-32 (characters) when the server allows, else UTF-8 / UTF-16,
  converted either way
- Capabilities Scry asks for beyond the basics: hierarchical document symbols, code action
  literals with resolve, rename prepare, `workspace/applyEdit`, and rust-analyzer's `hoverActions`

### 11.3 Diagnostics

Squiggles, overview-ruler marks, the message in the hover card (11.5); error / warning counts in
the status bar; every file's diagnostics listed in Problems (11.9). The hover card is the only
place the message shows in the editor: no separate popup over a squiggle.
- `]d` / `[d` (vim) and F8 / ⇧F8 go to the next / previous diagnostic in the file, wrapping
- Squiggles, the counts and Problems use the theme's `[diagnostics]` colours: `error`,
  `warning`, `info`, `hint` (VS Code themes: `editorError.foreground` and its siblings)

### 11.4 Completion

- As you type (from the first letter of a word, and after the server's trigger characters like
  `.`) and with ⌃Space. Like VS Code, items are filtered and ordered for what's typed (exact-case
  prefix, any-case prefix, then fuzzy matches favouring word starts; the server's own ranking
  breaks ties), and words from the file are offered after the server's items (files without a
  server get word completion only)
- The list looks like VS Code's suggest widget (Scry draws it; GPUI Kit's menu isn't used): a
  Codicon kind icon in VS Code's symbol colors, the label in the code font with the typed letters
  bold in the accent color, the signature dimmed after it, the module / type right-aligned;
  compact rows, up to 12 visible, the selected row outlined; a fixed 430 px wide (VS Code's
  default), the description always shows (a long label is cut off first), the selected row's
  highlight spans the full width, inset from the rounded border. It opens below the line (above
  when there's no room), lined up with the word
- Keys: ↑ ↓ / ⌃n ⌃p move, PageUp / PageDown jump, Enter / Tab insert (with the item's extra edits,
  e.g. an added `use`, in one undo step), a click inserts, Esc closes (in vim the next Esc leaves
  Insert mode); moving the cursor out of the word or leaving the editor closes it
- Beside it, VS Code's details panel shows the selected item's signature / type (code font,
  syntax colors) and documentation, drawn like the hover card, up to 440 px wide; it follows the
  selection and is hidden when the item has neither

### 11.5 Hover

The hover card looks like VS Code's (Scry draws it): resting the mouse on a word for a moment, or
`K`, shows the server's markdown — code blocks (the path and signature) in the code font with
syntax colors, `---` as thin dividers, documentation in the UI font with inline code tinted,
links in the link color (web links open in the browser), lists and bold / italic — with any
diagnostics on that word first, and rust-analyzer's "Go to A | B" links last (a link in this file
moves the cursor, others open a tab).
- It touches the word's line, above it (below near the top of the window), at most 600 × 360 px,
  scrolling when longer
- Moving off the word closes it after a short grace (~300 ms) so the mouse can reach the card;
  leaving the card, typing, scrolling, Esc or leaving the editor closes it

### 11.6 Navigation

- Go to definition: F12, ⌘-click, `gd`; definitions in other files (even outside the repo, e.g.
  the standard library) open in a tab at the target
- Document symbols (`textDocument/documentSymbol`) for Quick Open's `@` (9.4); a flat reply's
  range covers the whole item, so Scry lands on the declared name (skipping doc comments and
  attributes)

### 11.7 Code actions and rename

- Code actions (quick fixes, refactors): ⌘. or `gra` (also on a Visual selection) opens the
  editor's menu of the server's actions for the cursor or selection (with the diagnostics there);
  picking one applies its edit, or runs its command on the server (which may send edits back with
  `workspace/applyEdit`)
- Rename: F2, `grn`, or `:rename [name]` opens a small box just below the symbol with its name
  (from `prepareRename` when the server has it); Enter renames, Esc or a click anywhere else
  cancels
- Edits from rename and code actions can span files: files not open yet open in tabs and every
  change stays unsaved (one undo step per file), so they can be reviewed and saved; the status
  bar says how many files changed. Creating / renaming / deleting files isn't supported yet

### 11.8 Status bar

The active file's server (name, or "starting…" / "indexing…" / the failure) and the project's ⊗
errors ⚠ warnings.

### 11.9 Problems

VS Code's Problems view, in the bottom panel (4.3): every diagnostic the servers have sent for the
project, files open or not.
- Grouped by file: a header row (file icon, name, the folder dimmed, a count badge; the chevron or
  ←/→ folds it), then a row per diagnostic: severity icon, the message's first line, then dimmed
  `source(code)` and `[Ln, Col]`; hovering a row shows the whole message. Files by path, a file's
  diagnostics by severity, then position
- Its title row: "Problems" with the total, a filter box (matches the message, source, code or
  path) and a toggle to show errors only
- A click shows the place in the editor and keeps focus in the list; a double click or Enter goes
  there and focuses the editor. Arrows, Home / End move; `/` focuses the filter; Esc goes to the
  editor; with vim on, `j k gg G`, `h l` fold, `o` open (10.2)
- With none: "No problems have been detected in the workspace."

---

## Article 12 — Terminal

VS Code's integrated terminal, as panes in the editor area.

### 12.1 Terminals in the editor area

- A project opens on one terminal in the editor area (9.1, 9.8), started in the project's
  folder; run any agent in it (claude, codex, aider, …)
- ⌘T / ⌃⇧` (and the `+` after the tabs) opens a new login shell in a new tab, and a split (9.8)
  one in a new pane, in the focused terminal's folder (12.6), else the project's
- Each project has its own terminals, kept alive when you switch projects
- The terminal uses the editor background and the theme's terminal palette
- A terminal is never a preview; its icon follows its process (12.2). When the shell exits,
  Enter restarts it; View → Clear Terminal clears the screen and scrollback (and the shell's own
  ⌃L / `clear` work)
- Closing a terminal's pane ends its shell
- Right-click shows a context menu (native on macOS, like the editor's, 9.2) with shortcuts:
  Copy (⌘C, disabled without a selection), Paste (⌘V), Select All (⌘A); Split Right, Split Down,
  Float Pane / Dock Pane, Full Pane / Exit Full Pane (not on a floating pane), as in the pane's
  header (9.8); Clear Terminal; Close Terminal (⌘W). Right-clicking focuses the terminal and its
  pane and keeps the selection

### 12.2 Titles

Titles follow VS Code's `${process}`: the terminal's foreground process (`zsh` at the prompt,
`claude`, `nvim`, `cargo` while they run; checked twice a second). A startup command run without
job control counts too (the shell's newest child in the foreground group). Falling back to the
program's window title (OSC 0/2), then the shell's name once it has exited.

The process's name comes from its command line, not its executable: the name it was started as
(`argv[0]`, so `claude` even when the binary is named after its version, a login shell's `-`
dropped); for an interpreter (`node`, `bun`, `deno`, `python…`, `ruby`, `perl`) the script it runs
(`node …/bin/codex` is `codex`, `python -m aider` is `aider`); a name that still looks like a
version is replaced by its nearest folder other than `versions` / `bin`. When the command line
can't be read, the executable's name.

A terminal's icon (pane header, tab) is a small app-style tile (16 px, 4 px corners) for its
program, like macOS app icons:
- a full-colour logo on a white tile with a hairline border where Scry has one: Vim (`vim`, `vi`),
  Claude (`claude`), Gemini (`gemini`), Copilot, Cursor, opencode, Node.js (`node`, `npx`), npm,
  pnpm, Yarn, Bun, Deno, Python (`python…`, `ipython`, `pip`), uv, Rust (`cargo`, `rustc`), Go,
  Ruby, Java, Lua, Zig, Git (`git`, `lazygit`, `tig`), Docker, Kubernetes (`kubectl`), Make, just,
  PowerShell (Material Icon Theme, MIT)
- else its mark in white on a tile of its colour: Neovim's on blue (`nvim`), OpenAI's on black
  (`codex`), Homebrew's on amber (`brew`), tmux's on green (Simple Icons, CC0), Codicon `server`
  (`ssh`, `mosh`) and `pulse` (`htop`, `btop`, `top`) on grey
- shells and anything else: Codicon `terminal` on a dark tile

The logos are bundled with their licences and rasterised at twice their drawn size.

### 12.3 Startup command

`agent_command = "claude"` (3.5): the project's first terminal runs it with your interactive setup
(`$SHELL -l -i -c '<cmd>; exec $SHELL -l'`) and stays open as a normal shell afterwards.

### 12.4 Terminal features

Colors, mouse, scrollback, copy / paste, resize (engine: 2.7).
- Drag to select (⌥ for a rectangle), double-click a word, triple-click a line, ⌘A all; ⌘C copies
  with soft-wrapped lines joined; ⌘V pastes (bracketed when the program asks)
- Programs that track the mouse (vim, htop, agents) get clicks and the wheel in their own
  protocol; hold Shift to select instead. Full-screen programs without mouse support get arrow
  keys from the wheel; otherwise the wheel scrolls the scrollback
- Keys: all go to the program except ⌘ shortcuts and ⌃⇧ letter chords (5.3)
- Drawn on a pixel grid, like Ghostty and iTerm: the cell width is the font's character width
  rounded to whole pixels as Ghostty does (SF Mono 15: 9.03 → 9); the row height is the font's
  ascent plus descent, times `terminal_line_spacing` (3.5), rounded, with the spare height split
  above and below the text (SF Mono 15: 9 × 18 px cells, 9 × 22 at 1.24); colours are the 2026
  palette Scry's themes come from (black `#202020`… light, `#121314`… dark); the font enables `calt`, `liga` and `dlig`, like Ghostty; and each character is painted at its cell's whole-pixel position on a
  whole-pixel baseline (its own glyphs, fallbacks included), so text stays crisp on 1× displays
  where a fractional width (14 px SF Mono is 8.4 px wide) would put glyphs between pixels
- Nerd Font icons follow Ghostty's per-icon rules (its generated table, MIT, ported with its
  `constrain` logic): each icon's bounding box is scaled (fit, cover, fit-and-cover-one-cell or
  stretch, keeping its aspect ratio except stretch), padded, and aligned (start, end, centre,
  centre-in-first-cell) within the font's face box, using two cells when the next one is a space
  (up to the icon's maximum); the face box is the code font's width × ascent + descent, with
  icon heights as Ghostty computes them (the face height, or (2 × cap height + face height) / 3
  for a single cell). Text sits on Ghostty's baseline: the face centred in the unspaced row, the
  extra line spacing split above and below
- Box-drawing characters (U+2500–257F: light, heavy and double lines, corners, tees, crosses;
  dashed and rounded ones drawn solid and square) and block elements (U+2580–259F: full, half
  and eighth blocks, shades) are drawn as rectangles filling the cell exactly, like Ghostty and
  iTerm2, so borders join across cells and rows with no gaps (a font's glyphs don't reach the
  cell's edges)

### 12.5 Detach

Terminals run on the server ([`client-server.md`](client-server.md) 4.7). Closing the window leaves
them and their programs running; reattaching replays the screen (a libghostty-vt snapshot taken on
the server) and continues the live output, so `claude` is just where you left it, in the same
tab and pane (3.4). Once the reattached terminal knows its size, it nudges the PTY a row shorter
and back, so the program redraws for that size even when the server's PTY already had it (the
replayed screen was laid out in a fresh 80-column grid). Closing a project asks whether to detach (keep its shells and unsaved
edits for later) or stop them ([`client-server.md`](client-server.md) 5.2).

### 12.6 Working directory

Each terminal knows its working directory, and the last-focused terminal's drives the Explorer's
root (7.1) and so the Source Control repository (Article 6).
- Reported by the shell with OSC 7 (`file://host/path`, also OSC 1337 `CurrentDir`), as Ghostty's
  and VS Code's shell integration do; a report naming another host (e.g. inside `ssh`) is ignored
- Otherwise read from the system for the terminal's foreground process (macOS `proc_pidinfo`,
  Linux `/proc/<pid>/cwd`), on the server, with the title's twice-a-second check (12.2). Once a
  terminal has sent OSC 7 its reports win
- The Explorer follows a change within ~150 ms of it settling; focusing another terminal moves it
  to that terminal's folder; focusing a file or diff leaves it where it is

### 12.7 Agents in terminals

Coding agents (Claude Code, Codex, Gemini CLI…) run in terminals like any program. Scry knows a
terminal runs one from its foreground process (the names its icon is chosen by, 12.2), and helps in
two ways:
- **Plan files open beside it.** An agent that writes its plan to a file (Claude Code: the newest
  `~/.claude/plans/*.md`, on the project's machine) has it opened in an editor pane split to the
  right of its terminal, without taking focus, once the file is written or rewritten after the
  agent started (a terminal in a tab that isn't on screen gets it when the tab comes on screen).
  A file already open stays where it is (and reloads from disk, 9.2). Each file
  opens by itself once per terminal: closed, it comes back only when the agent writes another.
  Edit and save it there; Claude Code reads the file back when the plan is approved
- **Add to Agent** (⌥⌘K in the editor, also in its context menu) types a
  mention of the file into the agent's terminal and focuses it: `@src/main.rs#L10-20 ` for a
  selection (`#L10` for one line; a selection ending at the start of a line leaves that line out),
  `@src/main.rs ` without one. The path is relative to the terminal's folder (12.6) when the file
  is under it, else absolute; one with spaces is quoted (`@"my notes.md" `). It goes as a paste (bracketed when the program asked for it), with
  no Enter. The agent's terminal is the last-focused terminal running an agent, else any that is;
  with none, the status bar says so
- Later: Claude Code's IDE integration (the MCP server it finds by its `~/.claude/ide` lock file),
  so it sees the editor's selection as it changes and opens its diffs in Scry (Article 8)

---

## Article 13 — Extensions

Features beyond the core are extensions: WebAssembly components run by Scry's own host on
wasmtime (Apache-2.0), against an API written in WIT (`wit/scry-ext.wit`). Extensions never draw:
they read and change the text, the cursor and the selections, run Scry's commands, add key
bindings and fill the status bar, and Scry draws the result natively (1.3). Vim mode (Article 10)
is the first one, built in.

### 13.1 Packages

An extension is a folder holding `extension.toml` and up to two components:

```toml
id = "vim"                    # lowercase letters, digits and `-`
name = "Vim"
version = "0.1.0"
api = "0.1"                   # the WIT package version it was built against
client = "vim.wasm"           # the half that runs in the window (13.3)
# server = "server.wasm"      # the half that runs on the server (13.6, Planned)
surfaces = ["file-editor", "diff-view"]   # where its `key` export gets keys (13.3)

[[keybindings]]               # bound while the extension is on (13.4)
context = "FileList"
key = "j"
command = "list.next"
```

- Built-in extensions are compiled into the app (`extensions/` in the repository); user extensions
  are loaded from `~/.config/scry/extensions/<id>/`. A user extension with a built-in's id
  replaces it
- `api` must have the host's major version (and, before 1.0, its minor): anything else is not
  loaded, with a note in the status bar
- A broken manifest or component is skipped with a note in the status bar; the rest load
- Installing from a registry is **Planned**

### 13.2 Isolation

- Each extension runs in its own wasmtime store: its own memory, no access to Scry's
- The client half gets no files, network, environment or clock beyond what WASI needs to start;
  everything else goes through the API
- Each call has an instruction budget (wasmtime fuel, about a second's work), so a stuck
  extension can't hang the window; there is no timer thread. An extension that runs out or traps
  is turned off until the next launch or config reload, with a note in the status bar, and the
  keys it owned go back to the app
- Nothing runs while idle: extensions are called only on input, selection changes and config
  reloads
- Components are compiled once and cached (`~/Library/Caches/scry/extensions/`), keyed by the
  component's hash and the wasmtime version

### 13.3 Surfaces (the client API)

A surface is a view an extension can take keys in: a file tab's editor (`file-editor`) or a diff
view (`diff-view`). While an extension is on and lists the surface's kind, the surface's keys go to
the extension's `key` export before the app's key bindings, except ⌘ chords (5.3) and the keys the
surface's own popups take first (completion, hover, rename, Markdown preview chords). It returns
whether it used the key; an unused key carries on to the app.

The extension sees the focused surface through imports:
- **Text**: `line-count`, `line(row)` (a diff's filler and fold rows have none), `text`. Positions
  are a row and a byte column
- **Selections**: `selections` and `caret`. `set-selections(selections, caret, style)` replaces
  them; the style is a block, bar or underline cursor. The file editor draws a block cursor as the
  character under it selected (10.3)
- **Editing**: `edit(start, end, text)` replaces a range as one undo step. `set-typing(on)`: off,
  typing and the editor's own editing shortcuts do nothing (⌘X, ⌘V, ⌘⌫, ⌥⌫, Tab, ⌘[ ⌘] …; Cut
  and Paste are greyed out in the context menu); undo and redo still work. Diffs are never typed in
- **Clipboard**: `clipboard-read`, `clipboard-write`
- **Status bar**: `set-status(label, colour, line)` puts a badge (coloured with the theme's mode
  colours, 4.2) and a command line with a cursor first in the status bar (4.8) while the surface is
  active; `message(text, error)` is the status bar's message
- **Commands**: `execute(id, args)` runs a Scry command (13.5) after the call returns
- **Config**: `config` is the extension's own table from `config.toml` (13.7), as JSON
- `page-rows`: how many rows the surface shows

Exports: `init`, `surface-opened(id, kind)`, `surface-closed(id)`, `key(id, event)`,
`selection-changed(id, cause)` (the mouse with its click count, the app moving the cursor, or
new content), `save-state(id)` and `restore-state(id, state)` (a preview tab coming back, 9.2),
and `config-changed`.

Edits, selections, typing, the clipboard and the status take effect at once, so the extension
reads its own changes back within the call; commands run after it, and a command that moves the
cursor tells the extension with `selection-changed`.

### 13.4 Key bindings

`[[keybindings]]` in the manifest bind `key` (GPUI's notation: `g g`, `shift-g`, `ctrl-d`) to a
command (13.5) in a key context (`FileList`, `Explorer`, `DiffView`, …), only while the extension
is on. Views whose keys an extension takes leave out their own plain-letter bindings.

### 13.5 Commands

Commands have ids like `editor.save`. The focused surface handles its own (`editor.*`,
`diff.*`, `surface.*`); the others are the app's actions.

| Id | Does |
|---|---|
| `editor.save [close]`, `editor.reload` | `:w` (`:wq` closes after a successful save), `:e` (refused when there are unsaved changes) |
| `editor.open-file <path>` | opens a file in a tab (`:e <file>`) |
| `editor.go-to-definition`, `editor.hover`, `editor.code-actions`, `editor.rename [name]` | 11.5–11.7 |
| `editor.next-diagnostic <n>`, `editor.previous-diagnostic <n>` | 11.3 |
| `editor.undo <n>`, `editor.redo <n>` | the editor's own history |
| `surface.close`, `surface.go-to-line <n>` | `:q`, `:N` |
| `diff.next-change <n>`, `diff.previous-change <n>`, `diff.open-fold`, `diff.toggle-fold`, `diff.close-folds`, `diff.open-all-folds`, `diff.switch-side`, `diff.open-at-cursor`, `diff.inline`, `diff.side-by-side` | Article 8 |
| `tab.next`, `tab.previous`, `pane.focus-other`, `focus.file-list` | 5.3, 9.8 |
| `list.next`, `list.previous`, `list.first`, `list.last`, `list.collapse`, `list.expand`, `list.open`, `scm.discard` | the file list and the Explorer (7.2, 6.6) |

An unknown id is reported in the status bar.

### 13.6 Server half — **Planned (with Article 14)**

Long-running work that belongs next to the files (agents over ACP, linters, tools) goes in a
`server` component, run by the project's server ([`client-server.md`](client-server.md)); a
`server` world gives it processes and the project's files. The two halves of one extension
exchange messages (`send` / `on-message`) over the client–server connection. The ACP agent panel
(Article 14) is to be its first user, and decides its shape.

### 13.7 Configuration

`[extensions]` in `config.toml` (3.5) turns extensions on and off and holds their settings:

```toml
[extensions]
vim = false            # off

[extensions.vim]       # or: on, with settings
enabled = true
```

Built-in extensions are on unless turned off; user extensions too. Saving the config applies it
at once.

---

## Article 14 — Agent panel (ACP) — **Set aside**

Set aside: agents run in terminals (12.7), and the panel is to come back as an extension (Article
13). Its code stays in the app but nothing opens it: no title-bar button, keys or menu items, and
no agents are looked for at startup. What follows describes it as built.

The right card talks to coding agents over the [Agent Client Protocol](https://agentclientprotocol.com)
(ACP), the way Zed does, so an agent's work shows as native UI instead of a terminal. ⌥⌘B shows
or hides it (5.2); ⌘L opens it with the prompt box focused.

### 14.1 Agents

- Protocol: the `agent-client-protocol` crate (Apache-2.0), JSON-RPC over the agent's stdio, run
  by the server (client-server.md 4.9)
- Built in, found on the project's server (on `PATH`, else through `npx` when Node is there):

  | Agent | Installed | Else |
  |---|---|---|
  | Claude | `claude-agent-acp` | `npx -y @agentclientprotocol/claude-agent-acp` |
  | Codex | `codex-acp` | `npx -y @zed-industries/codex-acp` |
  | OpenCode | `opencode acp` | — |
  | Copilot | `copilot --acp --stdio` | — |
  | pi | `pi-acp` | `npx -y pi-acp` |

- More from `config.toml`: `[[agents]] name, command, args, env` (3.5); one named like a built-in
  replaces it
- Agents run on the project's server, which holds the ACP connection and the threads
  ([`client-server.md`](client-server.md) 4.9), as it holds terminals: closing the window
  (detaching) leaves an agent working, a permission it asks for meanwhile waits for the next
  client, and reopening the project shows each thread as it is, mid-turn included. With no
  daemon the app runs the same server in-process, so its agents end when the app quits
- One process per agent serves all its threads, each an ACP session in its thread's folder; when
  it exits, all of them end
- A thread whose agent ended keeps its transcript and offers **Continue**, which starts the agent
  again in the same session (ACP `session/load`) when the agent can load sessions, else in a new
  one; what the agent replays while loading isn't added again
- Threads are kept across restarts by the server (client-server.md 4.9; the layout, 3.4, keeps
  which threads a project shows, by id): each one's agent (by name), folder, title, session and transcript (its
  last 300 entries; plans and answered questions left out). A kept thread shows its transcript;
  its agent starts on the next prompt, in the same session when it can load it, and takes the
  prompt once ready
- An agent that fails to start or exits shows why in its thread (the last lines it wrote to
  stderr)

### 14.2 The panel

- Its threads are tabs in the title bar, in the part above the panel (as the left pane's buttons sit
  above it, 4.4): a pill per thread with its agent's logo (Claude's, OpenAI's for Codex,
  OpenCode's, Copilot's, π for pi, a sparkle for others) and title, a spinner while it works, `×`
  on hover to end it; then `+`, which lists the agents (new thread with…). That part grows and
  shrinks with the panel; past what fits, the pills scroll like the project's tabs (the wheel
  scrolls them sideways, the active one is brought into view). With one thread there are no tabs:
  its logo and title sit on the title bar, `×` beside them on hover (spinner while it works), then
  `+`. With no threads it's empty: no pills and no
  `+` (the panel lists the agents). ⌘N in the panel is a new thread with the last
  agent used
- No bar above the thread: its title, logo and `+` are the title bar's (above); the thread
  starts at the top of the panel
- A thread, streamed as the agent works, in one column (no Thread / Tasks / Edits tabs), drawn
  like a Claude Code chat in its terminal:
  - your prompts full width on a soft tint, after a dim `>`
  - the agent's replies after a `⏺`, as markdown drawn as the markdown preview draws it (9.6), at
    14 px with lines kept to about 75 characters; inline code in the code font and
    `ui.inline_code`. Fenced code blocks are syntax highlighted (the editor's tree-sitter
    languages, 2.6, in the theme's syntax colours)
  - its thinking as one dim line, opened by a click
  - its plan (ACP plan entries) as a checklist card: pending, in progress, done
  - **tool calls** as Claude Code writes them: `⏺` in the status colour (dim while it runs, green
    done, red failed), the tool's name in bold, then its file (relative to the thread's folder),
    command or pattern in brackets: `Update(src/main.rs)`, `Bash(cargo test)`, `Read(…)`,
    `Write(…)`, `Search(…)`. Under it, after a dim `⎿`: an edit's summary ("Updated main.rs with
    2 additions and 1 removal", "Wrote 20 lines to main.rs", with an open button that opens the
    file in an editor tab), else the first line of its output, else "Running…" while it runs. A
    click opens or folds the rest: an edit's diff, the changed lines in order with 3 lines of
    context, each with its line number in the file (a removed line its old number) and `+` / `-`,
    red and green the full width, the code syntax highlighted like the file. The agent sends an
    edit's snippet, not the whole file, so once the edit is done its place is found in the file
    on disk; until then, or if it can't be found, the lines have no numbers. A command shows its
    terminal (below); anything else its output. Commands and short edits (up to 12 changed
    lines) show open, the rest folded
  - permission requests as a card: a button per option the agent offers (allow once / always /
    reject), ringed in the focus colour while they wait
  - while the agent works, a **running card** at the end (tinted, `ui.agent_running_*`): what it's
    doing ("Updating CommandPalette.tsx", else "Thinking…"), the plan's current task ("Task 3 of
    3 · …") when it has one, the time since the turn started, **Stop** (Esc), and along its bottom
    the plan's progress (done of total) when there's a plan
- Above the prompt box, when the thread edited files, a **change bar**: "N files changed +a −r",
  and "· k in progress" while an edit runs. It only counts: changes are reviewed and kept in git
  (Article 8), not in the panel
- Then **context chips**: each `@path` in the prompt as a chip (file icon, name, `×` to take it out
  of the text), or the hint "@ to add context"
- The prompt box at the bottom, a raised card, grows with what you type, 3 to 8 lines: Enter
  sends (with no thread yet, it starts one with the last agent used), ⇧Enter starts a new line,
  Esc stops the turn (`session/cancel`). Its toolbar: `+` (writes `@` and lists files), the
  agent's current mode when it has several (e.g. Claude's plan mode; a click lists them to
  choose), and on the right the round send button, in the text colour once there's text (Stop
  while the agent works)
- Completion in the prompt box, in a list above it (↑↓ to choose, Enter or Tab to take, Esc to
  close; a click takes one too):
  - `@` then part of a path: the project's files (as Quick Open ranks them, 9.4); taking one writes
    `@path`. A sent prompt carries each `@path` naming a file as a link to it (ACP `resource_link`,
    `file://`), beside the text
  - `/` at the start: the agent's commands (ACP `available_commands_update`) with their
    descriptions; taking one writes `/name `. The prompt goes as typed, as agents expect
- Scry serves `fs/read_text_file` from its buffers (the unsaved text the server holds,
  client-server.md 4.6), so agents see unsaved edits, and `fs/write_text_file` by writing the
  file, which open tabs then reload
- Scry offers ACP's `terminal/*`, so agents that use it run their commands in Scry terminals on
  the project's server (client-server.md 4.9). The command's tool call shows the terminal's last
  lines live (up to 10 rows with something on them, drawn as the terminal draws, 12.4, at the
  terminal's own width, clipped by the panel) and
  **Open in Pane**, which shows it in a pane right of the focused one (9.8): watch it, scroll,
  type into it or stop it (⌃C); the agent still gets its output and exit status. Once the agent
  is done with it, it stays as it ended until the thread closes
- Keys in the panel: ⌘N new thread (last agent), ⌘E edit plan, ⌘↵ approve plan, Esc stop; ⌘L
  anywhere opens the panel at its prompt box (View ▸ Ask Agent)

### 14.3 Plans

When an agent asks to leave planning (Claude's `ExitPlanMode`, or any permission request whose
tool call carries a plan), the plan shows in the thread, rendered, with **Approve** (⌘↵),
**Keep planning**, and **Edit plan** (⌘E). Edit plan opens the plan file in an editor pane beside
the focused one: the agent's own file when it names one (Claude Code's `~/.claude/plans/*.md`,
which it reads back when approved, found in the request or as the last `plans/*.md` it wrote),
else one Scry writes (`/tmp/scry-plan-<id>.md` on the project's machine). Approve saves the plan if it has unsaved edits; when the agent doesn't
read its own file and the plan was edited, Scry follows the approval with a prompt carrying the
edited plan.

### 14.4 Later

Images in the prompt; choosing the agent's model (`session/set_model`); usage and cost where an
agent reports them; a notification when a detached agent asks for permission.
