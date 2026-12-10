# Scry — Specification

Scry is a lightweight, native code editor for working with AI coding agents, built to replace
VS Code. It keeps the VS Code features used every day: tabbed file editing with language servers
and vim mode, an Explorer, Quick Open, Source Control with live side-by-side and inline diffs, and
an integrated terminal where your agents run. Every change, made by you or an agent, shows up the
moment it lands on disk. All of it runs in one GPU-rendered native window with no web technology.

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
  - [3.1 Project tabs](#31-project-tabs)
  - [3.2 CLI and single instance](#32-cli-and-single-instance)
  - [3.3 Developing Scry with Scry](#33-developing-scry-with-scry)
  - [3.4 Session](#34-session)
  - [3.5 Configuration](#35-configuration)
- [Article 4 — Look and feel](#article-4--look-and-feel)
  - [4.1 UI mockup](#41-ui-mockup)
  - [4.2 Theme, fonts, icons](#42-theme-fonts-icons)
  - [4.3 Window and cards](#43-window-and-cards)
  - [4.4 Title bar](#44-title-bar)
  - [4.5 Project tabs](#45-project-tabs)
  - [4.6 Side cards](#46-side-cards)
  - [4.7 File icons](#47-file-icons)
  - [4.8 Status bar](#48-status-bar)
- [Article 5 — Layout and global keys](#article-5--layout-and-global-keys)
  - [5.1 Project tab keys](#51-project-tab-keys)
  - [5.2 Pane toggles](#52-pane-toggles)
  - [5.3 Focus](#53-focus)
  - [5.4 Resizing and narrow windows](#54-resizing-and-narrow-windows)
- [Article 6 — Source Control](#article-6--source-control)
  - [6.1 Left pane tabs](#61-left-pane-tabs)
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
  - [9.1 Tabs](#91-tabs)
  - [9.2 File tabs](#92-file-tabs)
  - [9.3 Copy location](#93-copy-location)
  - [9.4 Quick Open](#94-quick-open)
  - [9.5 Syntax highlighting](#95-syntax-highlighting)
  - [9.6 Markdown preview](#96-markdown-preview)
  - [9.7 Git gutter](#97-git-gutter)
  - [9.8 Split editors — **Planned**](#98-split-editors--planned)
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
- [Article 12 — Agent panel and terminal](#article-12--agent-panel-and-terminal)
  - [12.1 Panel](#121-panel)
  - [12.2 Tabs](#122-tabs)
  - [12.3 Startup command](#123-startup-command)
  - [12.4 Terminal features](#124-terminal-features)
  - [12.5 Detach — **Planned**](#125-detach--planned)
- [Article 13 — Extensions — **Planned**](#article-13--extensions--planned)

---

## Article 1 — Product

### 1.1 Purpose

Replace VS Code for day-to-day work alongside AI coding agents. Write and edit code, run your
agents beside it, watch what they change live, review it as VS Code would show it, then stage and
commit it, all without leaving one lightweight native window.

Extensions will be supported (Article 13, **Planned**). Until then the features they would add
are built in, and language servers bundled inside installed VS Code extensions are already used
(11.1).

Scry is splitting into a client (the window) and a server (the work), so you can close the window
with your agents still running, reattach later, and work on remote machines over SSH or Tailscale.
The design is in [`client-server.md`](client-server.md). The window talks to a background daemon
that owns terminals, files and unsaved edits (2.1, 3.2), and opens projects on other machines over
SSH or Tailscale (3.2).

### 1.2 Goals

- Look and feel like VS Code: its themes, icons, editor, Explorer and Source Control view
  (Article 4), using the UI mockup layout (4.1), with its default key bindings where they apply
- A VS Code-style editor with tree-sitter highlighting, language servers and full vim mode
  (Articles 9–11)
- List changed files with git status letter and color, grouped as Staged / Changes / Merge
  Changes (6.2); when a project opens its first changed file is selected so a diff shows at once
- Inline and side-by-side diffs with syntax and word-level highlights (Article 8)
- Update live within ~200 ms of a change on disk or in the index (6.3)
- VS Code's source control actions: stage, unstage, discard, commit, amend, push (6.4–6.6)
- One window, many projects, each in a tab, restored on relaunch (3.1, 3.4)
- An agent terminal beside every project (Article 12)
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
- `crates/scry-core`: no UI (git, status, diff, watching, config, session, vim engine, LSP
  client, file operations, file read and atomic write, the PTY), unit-tested with `cargo test`
- `crates/scry-app`: the GPUI application. It reaches the project's disk and runs processes (git,
  file IO, the watcher, terminals' PTYs, language servers) only through `Backend` (`backend.rs`),
  one per project tab. `Backend` talks to the daemon over a socket (`connection.rs`), or runs
  `scry-core` in-process (tests, and when the daemon can't start) ([`client-server.md`](client-server.md) 3)
- `crates/scry-proto`: client–server messages and framing
- `crates/scry-server`: the server, no GPUI: a library the app runs as its local daemon, and the
  `scry-server` binary for remote hosts. It keeps a libghostty-vt mirror of each terminal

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

### 3.1 Project tabs

Each tab holds one project (a git repository): its three pane cards and its status bar.
- Open with the folder picker (⌘T / ⌘O, or `+` in the title bar), drag and drop, the Dock icon /
  Finder's "Open With", or `scry <path>...` (3.2)
- Each project keeps its own terminals, editor tabs and layout, alive while you switch tabs
- A background tab shows when its repository changed (4.5)
- Tabs are restored on relaunch (3.4)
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
  debug builds): the app's own binary run as `scry --server-daemon`, started on demand. Closing the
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

`~/.config/scry/session.toml` (TOML, `serde` + `toml`) keeps the open project tabs, the active
one, and the window position; per project its layout (pane widths, which panes are shown, diff
mode, list or tree view, Explorer or Source Control), its kept file tabs and the active one, and
Quick Open's recently opened files (9.4).
- Saved half a second after a change and when the window closes; written atomically
- On launch the saved tabs reopen (folders that are gone are skipped), then any paths from the
  command line are added
- Diff tabs aren't saved; they follow the live status
- With the daemon, the layout lives on the server (`layout.toml` beside this file, written by the
  server) along with unsaved edits; this file's tabs are used only when the server has no layout
  yet, or when the daemon can't start ([`client-server.md`](client-server.md) 5.4)

### 3.5 Configuration

`~/.config/scry/config.toml`, watched: saving it applies the settings at once ("Reloaded
config.toml" in the status bar); a broken save keeps the current settings and shows the error.
Unknown keys, wrong types and out-of-range sizes are reported at startup and the defaults used.

| Key | Meaning | Default |
|---|---|---|
| `vim_mode` | vim keys (Article 10) | `true` |
| `soft_wrap` | file tabs wrap long lines at the editor's width, like VS Code's `editor.wordWrap`; applied to open tabs on save | `true` |
| `agent_command` | the agent terminal's startup command (12.3) | none |
| `commit_message_command` | Generate Commit Message's AI command (6.5) | `claude -p` when on PATH |
| `ui_font` | sidebar, tabs, status bar | the system font |
| `code_font` | diff, editor, terminal, vim command line | Menlo |
| `code_font_size`, `terminal_font_size` | 8–32; diff rows and terminal lines scale with them | 12 |
| `[lsp.<language>]` | `command`, `args`, `enabled` (11.1) | discovered |

A font that isn't installed falls back to its default with a note in the status bar. Files open
in Scry's own editor (Article 9); there is no external editor, and an `editor` key left in an old
config is ignored.

---

## Article 4 — Look and feel

Everything is drawn after the VS Code element named in each section.

### 4.1 UI mockup

```
+--------------------------------------------------------------------------------------------+
| ● ● ●  ▪ scry  main ×   ▪ api  feat/x ●   +                            [◧] [◫▤] [◨]     |  title bar + tabs
|  ╭───────────────╮ ╭─────────────────────────────────────────╮ ╭──────────────────────────╮ |
|  │ Explorer│Source│ │ app.rs ×  lib.rs  main.rs (Index)       │ │ claude ×  zsh  +   ↻ ⌫  │ |  card tab bars
|  │ Source Control⋯│ │ scry › app.rs                   [‹] [›] │ │ $ claude                 │ |
|  │ ▾ Staged    1 │ │  12  let a = 1       │  12  let a = 1     │ │ > fix the bug            │ |
|  │   app.rs    M │ │  13 -let b = 2       │  13 +let b = 3     │ │                          │ |
|  │ ▾ Changes   3 │ │                                         │ │                          │ |
|  │ ▸ Graph       │ │                                         │ │                          │ |
|  ╰───────────────╯ ╰─────────────────────────────────────────╯ ╰──────────────────────────╯ |
|  NORMAL  ⎇ main ↑2 ↓0  M 3 A 1 D 0              app.rs  Ln 13   Side by Side   ● Live       |  status bar
+--------------------------------------------------------------------------------------------+
```

### 4.2 Theme, fonts, icons

- VS Code's "2026 Dark" and "2026 Light" themes (`theme-defaults/themes/2026-*.json`), following
  the OS appearance; the middle card uses the editor colour, darker than the side cards. Dark tab
  bars are VS Code's `#202122` (sampled), so an active tab in the editor colour `#121314` stands
  out
- UI font: the system font (SF Pro on macOS); code font: monospace (SF Mono / Menlo by default,
  configurable, 3.5)
- Icons: VS Code's Codicons (CC-BY 4.0), bundled as SVGs (GPUI won't load the Codicons font
  because it has no `m` glyph)

### 4.3 Window and cards

Like VS Code with floating panels: a thin title bar on top, then the three panes (files | editor |
agent) as rounded cards (1 px border, ~8 px radius) separated by small gaps on a slightly
different window background, then the status bar. The gaps are the resize handles (5.4).

### 4.4 Title bar

Scry's own title bar, like VS Code's custom title bar on macOS (35 px tall): a transparent
titlebar with the traffic lights inside it, then the project tabs (4.5), and on the right: toggle
file list, Side-by-side / Inline switch, toggle agent panel (and the `DEV` badge in debug builds,
3.3).
Drag empty space to move the window, double-click to zoom. The title bar uses the editor tab
bar's tone (`#202122` dark, `#f0f0f3` light) so the active project tab stands out.

### 4.5 Project tabs

Styled like VS Code editor tabs: small colored icon with the repo's first letter, repo name,
dimmed branch, change count badge.
- The card tab geometry (4.6) on the title bar's bottom border: the active tab has the body's
  color and flows into it, with edges, rounded top corners and flares on both sides (it isn't in a
  card's corner), and a close `×`; dividers between inactive tabs
- Others are dimmed and show `×` on hover, or a `●` when their repo changed in the background
- `+` opens a project; drag tabs to reorder

### 4.6 Side cards

Every card's tab bar (left, editor, right) has VS Code's exact geometry:
- 31 px tall plus a 1 px bottom border, a shade darker than the card
- The active tab, in the card's or editor's colour, runs the bar's full height, sitting flush in the
  card's top-left corner when it's first. It has a 1 px edge on each inner side, a 6 px rounded top
  corner there (its edge line follows the curve), and a 6 px flare where that edge meets the
  bottom border; it covers the border
  below it, so it flows into the content
- Inactive tabs have no background; a 1 px × 16 px divider sits between two inactive tabs
- Inside a tab: 5 px left padding, a 16 px icon, 5 px gaps, an 18 px close button (16 px `×`)
  and 7 px right padding; the title is regular weight (also on the active tab), sits 1 px below
  centre and truncates when narrow
- Edges and the bar's border use the card border colour (`#e5e5e6` light, as VS Code)

The bar is followed by a title row with actions on the right. Left: Explorer / Source
Control (6.1); right: terminals (12.2). The left card's text is 1 px smaller than the rest of the UI (12 px rows
and tabs, 11 px folder paths, status letters and titles, 10 px badges), like VS Code's denser side
bar.

### 4.7 File icons

VS Code's built-in "Modern" file icon theme (MIT, monochrome SVGs, bundled from VS Code by
`scripts/gen-file-icons.py`, which also writes the lookup table), looked up like VS Code: by file
name, then extension longest first (`d.ts` before `ts`), then the extensions and file names of
the languages the theme maps (from VS Code's built-in language contributions), else the plain
file icon; folders use the theme's folder / open-folder icons. Icons take the label's color (git
status colors included, in the Explorer); the Source Control list keeps names and icons in the
text color. Used in the Explorer, the Source Control list, editor tabs and Quick Open.

### 4.8 Status bar

VS Code's status bar without a border, on the window background (small Codicons, compact labels),
one per project tab. From left to right:
- Vim mode badge, colored per mode (10.7); in COMMAND and SEARCH mode the bar becomes the `:` /
  `/` input line, like vim's command line
- Branch with ahead/behind counts against upstream (↑ ahead, ↓ behind); a detached HEAD shows the
  short SHA
- Change counts by status (M / A / D / U / conflicts) in the status colors
- Language server state and ⊗ errors ⚠ warnings (11.8)
- The active file's path and position: `Ln 13` in a diff, `Ln, Col` in a file tab; "n of m"
  while searching
- Diff mode: Side by Side / Inline; clicking it switches
- Watcher state: ● Live (green), Paused, or an error (e.g. not a git repo, git not found)
- Short messages (saved, copied, errors) appear here for a few seconds
- Clicking the branch or counts focuses the file list

---

## Article 5 — Layout and global keys

### 5.1 Project tab keys

`⌘T` / `⌘O` open a project in a new tab, `⌘W` closes the active editor tab and then the project tab
once none are left, `⌘1…⌘9` select a tab (`⌘9` = last), `⌘⇧]` / `⌘⇧[` next / previous project tab.

### 5.2 Pane toggles

VS Code's: `⌘B` (`ctrl-b` on Linux / Windows) shows or hides the left pane, `⌥⌘B` (`ctrl-alt-b`) the
right (agent) pane; the title bar buttons do the same.
- Hiding the pane that has keyboard focus moves focus to the editor area (the active tab), so keys
  keep going somewhere visible; showing a pane doesn't take focus
- Which panes are shown is kept per project tab in the session (3.4)
- On Linux / Windows, `ctrl-b` typed in a vim-mode editor stays vim's (page up), and the terminal
  keeps it (tmux and shells use it): toggle from another pane or the title bar there

### 5.3 Focus

- `⌘` moves focus to the terminal and back to the file list; clicking elsewhere also leaves it
- In the terminal, Esc goes to the program (agents use it to interrupt); ⌘ shortcuts and ⌃⇧
  letter chords (e.g. ⌃⇧G) still reach Scry, like VS Code's terminal (a terminal can't tell ⌃⇧G
  from ⌃G anyway)
- Vim (file tabs and diffs) takes plain and ⌃ keys only: ⌘, ⌃⇧ and ⌃⌥ chords go to the app, so
  ⌃⇧G and ⇧⌘E work with an editor or a diff focused
- Tab switches between the file list and the diff; Esc in a diff (vim off) goes back to the list

### 5.4 Resizing and narrow windows

- All three panes resize by dragging the gaps between them; sizes are saved per project
- Narrow windows: the agent panel collapses first, then the file list

---

## Article 6 — Source Control

The left card's Source Control tab: VS Code's Source Control view.

### 6.1 Left pane tabs

Explorer and Source Control tabs at the top of the left card (Codicons `files` and
`source-control` with their titles), styled as 4.6. The choice is kept per project (Source
Control by default); `⇧⌘E` shows the Explorer, `⌃⇧G` Source Control, each focusing its list.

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
- When a project opens, its first changed file is selected so a diff shows at once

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

---

## Article 7 — Explorer

The left card's Explorer tab: VS Code's file explorer.

### 7.1 Tree

- Every file in the repository, tracked and untracked (`git ls-files`); gitignored ones dimmed,
  and ignored folders like `target/` or `node_modules/` arrive as one entry, read from disk only
  when opened
- A root row with the repository's name (collapsible) and indent guides; folders first, then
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
- Open to Side opens the file in a kept tab until split editors land (9.8)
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

The middle card: VS Code's editor group. Origin: a tabbed editor in the middle pane using GPUI
Kit's editor (https://gpui-kit.com/component/editor/), with tree-sitter highlighting, language
servers and full vim mode.

### 9.1 Tabs

A card tab bar (4.6). A tab is one of:
- **File** (9.2), from the Explorer, Quick Open, a Source Control row's "open file", a diff (see
  below), or a definition in another file
- **Diff** (Article 8), from Source Control; diff tabs share one diff view (switching back reloads
  it)
- **Commit diff**, read-only, from the Graph (6.7)

Behaviour:
- A single click opens a preview tab (title in italics) that the next single click replaces; a
  double-click, Enter or an edit keeps it
- ⌘E (Open File, also in the app menu), Enter / `o` in a diff, or double-clicking a diff line
  opens the selected change's file in a kept file tab at the diff's current line, focused; a
  deleted file can't be opened (the status bar says so)
- Opening a file that's already open focuses its tab; new tabs open right of the active one;
  closing a tab activates its neighbour
- ⌘S saves, ⌘W closes the active tab (the project tab once none are left), ⌃Tab / ⌃⇧Tab cycle
  editor tabs
- Each tab has its own breadcrumb; the Explorer reveals the active tab's file
- Kept file tabs are restored with the session (3.4); diff tabs follow the live status instead
- The right end of the tab bar shows actions for the active tab's file type (Markdown: 9.6)

### 9.2 File tabs

- GPUI Kit's editor, editable, with line numbers, folding, search / replace (⌘F), multiple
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

VS Code's Go to File. ⌘P, from anywhere in the project tab, shows a box at the top of the window,
centered and as wide as VS Code's (62% of the window, at most 600 px), with a search field ("Search files by name (append : to go to line or @ to go to
symbol), or paste a path") over a list (file icon, name, dimmed folder).
- **Empty field**: the project's recently opened files, most recent first (the active file
  first), kept with the session (up to 50). Hovering a recent row shows `×` to remove it
- **Typing** filters fuzzily (letters in order, case-insensitive): matches in the file name beat
  matches in its path (a query with `/` matches the whole path), word starts (after `/ . _ -`,
  camelCase) and runs of letters rank higher, then shorter paths; spaces are ignored. Results come
  in two groups, **recently opened** then **file results** (every file in the work tree from `git
  ls-files`, gitignored ones left out, re-listed in the background each time the box opens),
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
  start Visual mode. The editor area has one tab group, so the side preview lives inside the
  file's tab
- Tab bar actions: "Open Preview" (Codicon `preview`, ⌘⇧V) and "Open Preview to the Side"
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

### 9.8 Split editors — **Planned**

The editor area splits into up to three editor groups, each showing its own file.
- `⌃w v` splits vertically, `⌃w s` horizontally (vim's window keys)
- `⌃w q` / `:q` close the active split's file (the split closes with its last file)

---

## Article 10 — Vim mode

Scry's own vim engine (no GPL code, 1.3).

### 10.1 Scope

- On by default; `vim_mode = false` (3.5) gives plain arrow / mouse navigation everywhere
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

Started per project and language when a file of that language opens; used by file tabs.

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

- One server per project and language, started lazily
- Full-text document sync (debounced ~150 ms while typing, and sent right away before any
  request, so completion after `.` sees the `.`), `didSave`, `didClose`
- Positions negotiated as UTF-32 (characters) when the server allows, else UTF-8 / UTF-16,
  converted either way
- Capabilities Scry asks for beyond the basics: hierarchical document symbols, code action
  literals with resolve, rename prepare, `workspace/applyEdit`, and rust-analyzer's `hoverActions`

### 11.3 Diagnostics

Squiggles, overview-ruler marks, the message in the hover card (11.5); error / warning counts in
the status bar.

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

---

## Article 12 — Agent panel and terminal

The right card: VS Code's secondary side bar holding a tabbed terminal.

### 12.1 Panel

- Starts in the repository root; run any agent in it (claude, codex, aider, …)
- Each project tab has its own terminals, kept alive when you switch tabs
- The terminal uses the editor background and the theme's terminal palette
- Restart and clear (right of the tab bar) act on the active tab; when the shell exits, Enter
  restarts it

### 12.2 Tabs

- A card tab bar (4.6), the active tab in the editor colour flowing into the terminal; `×` on
  the active tab and on hover; tabs share the width and truncate titles), then `+` to open a new
  login shell in the repository root
- Titles follow VS Code's `${process}`: the terminal's foreground process (`zsh` at the prompt,
  `claude`, `nvim`, `cargo` while they run; checked twice a second). A startup command run
  without job control counts too (the shell's newest child in the foreground group). Falling back
  to the program's window title (OSC 0/2), then the shell's name once it has exited
- Tabs close with their `×`; closing the last one reopens a fresh agent shell

### 12.3 Startup command

`agent_command = "claude"` (3.5): the first terminal's shell runs it with your interactive setup
(`$SHELL -l -i -c '<cmd>; exec $SHELL -l'`) and stays open as a normal shell afterwards.

### 12.4 Terminal features

Colors, mouse, scrollback, copy / paste, resize (engine: 2.7).
- Drag to select (⌥ for a rectangle), double-click a word, triple-click a line, ⌘A all; ⌘C copies
  with soft-wrapped lines joined; ⌘V pastes (bracketed when the program asks)
- Programs that track the mouse (vim, htop, agents) get clicks and the wheel in their own
  protocol; hold Shift to select instead. Full-screen programs without mouse support get arrow
  keys from the wheel; otherwise the wheel scrolls the scrollback
- Keys: all go to the program except ⌘ shortcuts and ⌃⇧ letter chords (5.3)

### 12.5 Detach

Terminals run on the server ([`client-server.md`](client-server.md) 4.7). Closing the window leaves
them and their programs running; reattaching replays the screen (a libghostty-vt snapshot taken on
the server) and continues the live output, so `claude` is just where you left it. Closing a
terminal tab ends its shell; closing a project tab asks whether to detach (keep its shells and
unsaved edits for later) or stop them ([`client-server.md`](client-server.md) 5.2).

---

## Article 13 — Extensions — **Planned**

Scry will support extensions, so features beyond the built-in set don't each have to be built into
Scry itself. The design is not decided yet. It must keep to 1.3: no webview or web UI, no GPL
code, and near 0% CPU when idle. Open questions:

- Which extensions: VS Code extensions (a Node.js extension host speaking VS Code's API), Scry's
  own extension format, or both
- How much of VS Code's API to cover, and how extension UI (views, commands, settings) maps onto
  Scry's native panes
- Where extensions are installed from (Open VSX, the VS Code Marketplace, local folders) and how
  they are isolated from Scry's process
